//! The container images that machines are made of (ADR 0023): containerd gets
//! them from a registry, checks and unpacks them, in a namespace of hideCore's
//! so that Docker does not list them.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use prost::Message;
use serde_json::Value;

use crate::containerd::{Containerd, Nothing, View, chain, root_of};
use crate::places::Engine;

const NAMESPACE: &str = "hidecore";

/// How Docker's containerd unpacks images.
const SNAPSHOTTER: &str = "overlayfs";

/// An image no machine was made of for this long goes.
const KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// How often to look how far a download is.
const LOOK: Duration = Duration::from_millis(300);

pub struct Images {
    containerd: Containerd,
    here: fn(&std::path::Path) -> PathBuf,
}

/// The files of an image, for as long as it is open.
pub struct Files {
    pub root: std::os::fd::OwnedFd,
    view: View,
}

impl Files {
    pub async fn close(self) {
        // The mount goes first: it uses what the view holds.
        drop(self.root);
        self.view.remove().await;
    }
}

impl Images {
    pub fn of(engine: &Engine) -> Self {
        Self {
            containerd: Containerd {
                socket: engine.containerd.clone(),
                namespace: NAMESPACE,
            },
            here: engine.here,
        }
    }

    /// Gets `reference` (`docker.io/library/ubuntu:26.04`) for this processor,
    /// or finds that it is here and still what its tag names. `on` hears the
    /// bytes that came, of how many.
    pub async fn pull(&self, reference: &str, mut on: impl FnMut(u64, u64)) -> io::Result<()> {
        let platform = Platform {
            os: "linux".to_owned(),
            architecture: architecture().to_owned(),
        };
        let source = Registry {
            reference: reference.to_owned(),
        };
        let store = ImageStore {
            name: reference.to_owned(),
            platforms: vec![platform.clone()],
            unpacks: vec![Unpack {
                platform: Some(platform),
                snapshotter: SNAPSHOTTER.to_owned(),
            }],
        };
        let request = Transfer {
            source: Some(Any::of("containerd.types.transfer.OCIRegistry", &source)),
            destination: Some(Any::of("containerd.types.transfer.ImageStore", &store)),
        };
        let pulling = self
            .containerd
            .ask::<Nothing>("transfer.v1.Transfer/Transfer", &request);
        tokio::pin!(pulling);
        let mut parts: HashMap<String, (u64, u64)> = HashMap::new();
        loop {
            tokio::select! {
                result = &mut pulling => return result.map(drop),
                () = tokio::time::sleep(LOOK) => {}
            }
            let coming: Statuses = self
                .containerd
                .ask("content.v1.Content/ListStatuses", &ListStatuses {})
                .await?;
            // What is no longer listed has come whole.
            for (done, total) in parts.values_mut() {
                *done = *total;
            }
            for part in coming.statuses {
                let part_of = |number: i64| u64::try_from(number).unwrap_or(0);
                parts.insert(part.name, (part_of(part.offset), part_of(part.total)));
            }
            let sum = |of: fn(&(u64, u64)) -> u64| parts.values().map(of).sum::<u64>();
            on(sum(|part| part.0), sum(|part| part.1));
        }
    }

    /// The digest an image was got by.
    pub async fn digest(&self, reference: &str) -> io::Result<String> {
        let name = Name {
            name: reference.to_owned(),
        };
        let found: Found = self.containerd.ask("images.v1.Images/Get", &name).await?;
        let target = found.images.into_iter().find_map(|image| image.target);
        target
            .map(|target| target.digest)
            .ok_or_else(|| io::Error::other(format!("{reference} has no digest")))
    }

    /// Opens an image that was got.
    pub async fn open(&self, reference: &str) -> io::Result<Files> {
        let mut manifest = self.json(&self.digest(reference).await?).await?;
        // One for many platforms lists them.
        if let Some(manifests) = manifest["manifests"].as_array() {
            let ours = manifests
                .iter()
                .find(|one| {
                    one["platform"]["os"] == "linux"
                        && one["platform"]["architecture"] == architecture()
                })
                .and_then(|one| one["digest"].as_str())
                .ok_or_else(|| {
                    io::Error::other(format!("{reference} is not made for {}", architecture()))
                })?;
            manifest = self.json(ours).await?;
        }
        let config = manifest["config"]["digest"].as_str().unwrap_or_default();
        let config = self.json(config).await?;
        let layers: Vec<String> = config["rootfs"]["diff_ids"]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(|layer| layer.as_str().map(str::to_owned))
            .collect();
        let last =
            chain(&layers).ok_or_else(|| io::Error::other(format!("{reference} has no files")))?;
        let view = View::new(self.containerd.clone(), SNAPSHOTTER.to_owned());
        let root = match view.mounts(&last).await {
            Ok(mounts) => root_of(&mounts, self.here),
            Err(error) => Err(error),
        };
        match root {
            Ok(root) => Ok(Files { root, view }),
            Err(error) => {
                view.remove().await;
                Err(error)
            }
        }
    }

    /// Deletes the images that nothing was made of for a month.
    pub async fn forget_old(&self) -> io::Result<()> {
        let list: Found = self
            .containerd
            .ask("images.v1.Images/List", &All {})
            .await?;
        let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let oldest = since.unwrap_or_default().saturating_sub(KEPT).as_secs();
        for image in list.images {
            let updated = image.updated_at.map_or(0, |time| time.seconds);
            if u64::try_from(updated).unwrap_or(0) < oldest {
                self.remove(&image.name).await?;
            }
        }
        Ok(())
    }

    /// Removes an image. What is no other one's goes from the disk with it.
    pub async fn remove(&self, reference: &str) -> io::Result<()> {
        let name = Name {
            name: reference.to_owned(),
        };
        self.containerd
            .ask::<Nothing>("images.v1.Images/Delete", &name)
            .await
            .map(drop)
    }

    /// Reads a manifest or a configuration, by its digest.
    async fn json(&self, digest: &str) -> io::Result<Value> {
        const MOST: usize = 4 << 20;
        let read = ReadContent {
            digest: digest.to_owned(),
        };
        let mut text = Vec::new();
        self.containerd
            .stream("content.v1.Content/Read", &read, &[], |part: Content| {
                text.extend_from_slice(&part.data);
                text.len() <= MOST
            })
            .await?;
        serde_json::from_slice(&text).map_err(io::Error::other)
    }
}

/// This processor, as images name it.
fn architecture() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    }
}

// containerd's messages: only the fields used here.

#[derive(Clone, PartialEq, Message)]
struct Any {
    #[prost(string, tag = "1")]
    kind: String,
    #[prost(bytes = "vec", tag = "2")]
    value: Vec<u8>,
}

impl Any {
    fn of(kind: &str, message: &impl Message) -> Self {
        Self {
            kind: kind.to_owned(),
            value: message.encode_to_vec(),
        }
    }
}

#[derive(Clone, PartialEq, Message)]
struct Transfer {
    #[prost(message, optional, tag = "1")]
    source: Option<Any>,
    #[prost(message, optional, tag = "2")]
    destination: Option<Any>,
}

#[derive(Clone, PartialEq, Message)]
struct Registry {
    #[prost(string, tag = "1")]
    reference: String,
}

#[derive(Clone, PartialEq, Message)]
struct ImageStore {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(message, repeated, tag = "3")]
    platforms: Vec<Platform>,
    #[prost(message, repeated, tag = "10")]
    unpacks: Vec<Unpack>,
}

#[derive(Clone, PartialEq, Message)]
struct Unpack {
    #[prost(message, optional, tag = "1")]
    platform: Option<Platform>,
    #[prost(string, tag = "2")]
    snapshotter: String,
}

#[derive(Clone, PartialEq, Message)]
struct Platform {
    #[prost(string, tag = "1")]
    os: String,
    #[prost(string, tag = "2")]
    architecture: String,
}

#[derive(Clone, PartialEq, Message)]
struct ListStatuses {}

#[derive(Clone, PartialEq, Message)]
struct Statuses {
    #[prost(message, repeated, tag = "1")]
    statuses: Vec<Status>,
}

#[derive(Clone, PartialEq, Message)]
struct Status {
    #[prost(string, tag = "3")]
    name: String,
    #[prost(int64, tag = "4")]
    offset: i64,
    #[prost(int64, tag = "5")]
    total: i64,
}

#[derive(Clone, PartialEq, Message)]
struct ReadContent {
    #[prost(string, tag = "1")]
    digest: String,
}

#[derive(Clone, PartialEq, Message)]
struct Content {
    #[prost(bytes = "vec", tag = "2")]
    data: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
struct Name {
    #[prost(string, tag = "1")]
    name: String,
}

#[derive(Clone, PartialEq, Message)]
struct All {}

/// The answer to one image, and to all of them.
#[derive(Clone, PartialEq, Message)]
struct Found {
    #[prost(message, repeated, tag = "1")]
    images: Vec<Image>,
}

#[derive(Clone, PartialEq, Message)]
struct Image {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(message, optional, tag = "3")]
    target: Option<Descriptor>,
    #[prost(message, optional, tag = "8")]
    updated_at: Option<Timestamp>,
}

#[derive(Clone, PartialEq, Message)]
struct Descriptor {
    #[prost(string, tag = "2")]
    digest: String,
}

#[derive(Clone, PartialEq, Message)]
struct Timestamp {
    #[prost(int64, tag = "1")]
    seconds: i64,
}
