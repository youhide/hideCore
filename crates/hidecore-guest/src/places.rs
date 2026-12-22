//! Finds the files of a volume or an image (ADR 0020): a volume where Docker
//! says it is, and an image as a view of its layers that containerd, which
//! Docker keeps them in, holds for as long as it is looked at.

use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use bollard::Docker;
use bollard::query_parameters::InspectImageOptions;
use hidecore_core::files::Place;
use prost::Message;
use rustix::fs::{AtFlags, Mode, OFlags, ResolveFlags, StatxFlags, open, openat, openat2, statx};
use rustix::mount::{
    FsMountFlags, FsOpenFlags, MountAttrFlags, fsconfig_create, fsconfig_set_flag,
    fsconfig_set_string, fsmount, fsopen,
};
use sha2::{Digest, Sha256};

use crate::files::Tree;

/// containerd's namespace for what is Docker's.
const NAMESPACE: &str = "moby";

/// After this, containerd drops a view that nobody dropped.
const LEASE: Duration = Duration::from_secs(24 * 60 * 60);

/// The engine whose volumes and images these are.
pub struct Engine {
    pub docker: PathBuf,
    pub containerd: PathBuf,
    /// The root of the system the engine runs in, with its mounts.
    pub root: OwnedFd,
    /// Where a path of the engine's is for this process.
    pub here: fn(&Path) -> PathBuf,
}

/// A place that is open. [`Self::close`] gives back what holds it.
pub struct Opened {
    pub tree: Tree,
    view: Option<View>,
}

impl Engine {
    pub async fn open(&self, place: &Place) -> io::Result<Opened> {
        let docker = Docker::connect_with_unix(
            &self.docker.to_string_lossy(),
            60,
            bollard::API_DEFAULT_VERSION,
        )
        .map_err(io::Error::other)?;
        match place {
            Place::Volume { name } => {
                let tree = self.volume(&docker, name).await?;
                Ok(Opened { tree, view: None })
            }
            Place::Image { name } => self.image(&docker, name).await,
        }
    }

    async fn volume(&self, docker: &Docker, name: &str) -> io::Result<Tree> {
        let volume = docker.inspect_volume(name).await.map_err(refused)?;
        let path = volume.mountpoint.trim_start_matches('/');
        if path.is_empty() {
            return Err(io::Error::other(format!(
                "its driver, {}, does not say where it is",
                volume.driver
            )));
        }
        let folder = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let root = openat2(
            &self.root,
            path,
            folder,
            Mode::empty(),
            ResolveFlags::IN_ROOT | ResolveFlags::NO_MAGICLINKS,
        )?;
        // What an NFS or tmpfs volume holds is there only while mounted.
        if volume.options.contains_key("device") {
            let mount = |folder: &OwnedFd| {
                statx(folder, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
                    .map(|status| status.stx_mnt_id)
            };
            if mount(&root)? == mount(&openat(&root, "..", folder, Mode::empty())?)? {
                return Err(io::Error::other(
                    "Docker mounts this volume only while a container uses it, and none does",
                ));
            }
        }
        Ok(Tree::closed(root))
    }

    async fn image(&self, docker: &Docker, name: &str) -> io::Result<Opened> {
        let image = docker
            .inspect_image(name, None::<InspectImageOptions>)
            .await
            .map_err(refused)?;
        let layers = image
            .root_fs
            .and_then(|root| root.layers)
            .unwrap_or_default();
        let Some(last) = chain(&layers) else {
            return Err(io::Error::other(
                "it has no files: it was made from nothing",
            ));
        };
        let snapshotter = docker.info().await.map_err(refused)?.driver;
        let view = View {
            containerd: self.containerd.clone(),
            snapshotter: snapshotter.unwrap_or_default(),
            id: unique(),
        };
        let root = match view.mounts(&last).await {
            Ok(mounts) => root_of(&mounts, self.here),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Err(io::Error::other(
                "Docker has not unpacked it: it may be for another architecture",
            )),
            Err(error) => Err(error),
        };
        match root {
            Ok(root) => Ok(Opened {
                tree: Tree::whole(root),
                view: Some(view),
            }),
            Err(error) => {
                view.remove().await;
                Err(error)
            }
        }
    }
}

impl Opened {
    pub async fn close(self) {
        // The mount goes first: it uses what the view holds.
        drop(self.tree);
        if let Some(view) = self.view {
            view.remove().await;
        }
    }
}

/// What Docker said, without what bollard says around it.
fn refused(error: bollard::errors::Error) -> io::Error {
    match error {
        bollard::errors::Error::DockerResponseServerError { message, .. } => {
            io::Error::other(message)
        }
        error => io::Error::other(error),
    }
}

/// The name containerd has for an image's files after its last layer: each
/// layer hashed with what is below it (OCI's chain ID).
fn chain(layers: &[String]) -> Option<String> {
    let mut layers = layers.iter();
    let first = layers.next()?.clone();
    Some(layers.fold(first, |below, layer| {
        let hash = Sha256::digest(format!("{below} {layer}"));
        let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
        format!("sha256:{hex}")
    }))
}

/// No other view's, also after the agent began again.
fn unique() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    format!(
        "hidecore-files-{}-{}",
        since.unwrap_or_default().as_nanos(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// The folder that `mounts` would show, mounted nowhere: it goes with what is
/// returned.
fn root_of(mounts: &[Mount], here: fn(&Path) -> PathBuf) -> io::Result<OwnedFd> {
    let unknown = || io::Error::other(format!("a kind of image nobody expected: {mounts:?}"));
    let [mount] = mounts else {
        return Err(unknown());
    };
    let folder = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    if mount.kind == "bind" {
        return Ok(open(here(Path::new(&mount.source)), folder, Mode::empty())?);
    }
    let layers = mount
        .options
        .iter()
        .find_map(|option| option.strip_prefix("lowerdir="));
    let (true, Some(layers)) = (mount.kind == "overlay", layers) else {
        return Err(unknown());
    };
    let overlay = fsopen("overlay", FsOpenFlags::FSOPEN_CLOEXEC)?;
    // One by one: together they may not fit where mount options go.
    for layer in layers.split(':') {
        fsconfig_set_string(&overlay, "lowerdir+", here(Path::new(layer)))?;
    }
    fsconfig_set_flag(&overlay, "ro")?;
    fsconfig_create(&overlay)?;
    let attributes = MountAttrFlags::MOUNT_ATTR_RDONLY
        | MountAttrFlags::MOUNT_ATTR_NODEV
        | MountAttrFlags::MOUNT_ATTR_NOSUID
        | MountAttrFlags::MOUNT_ATTR_NOEXEC;
    Ok(fsmount(
        &overlay,
        FsMountFlags::FSMOUNT_CLOEXEC,
        attributes,
    )?)
}

/// A read-only snapshot, which keeps an image's layers, and the lease that
/// keeps the snapshot.
struct View {
    containerd: PathBuf,
    snapshotter: String,
    id: String,
}

impl View {
    /// Makes the view of `snapshot` and says how to mount it.
    async fn mounts(&self, snapshot: &str) -> io::Result<Vec<Mount>> {
        let expires = SystemTime::now() + LEASE;
        let lease = LeaseCreate {
            id: self.id.clone(),
            labels: [("containerd.io/gc.expire".to_owned(), rfc3339(expires))].into(),
        };
        self.ask::<Nothing>("leases.v1.Leases/Create", &lease)
            .await?;
        let view = ViewSnapshot {
            snapshotter: self.snapshotter.clone(),
            key: self.id.clone(),
            parent: snapshot.to_owned(),
        };
        let answer: SnapshotMounts = self.ask("snapshots.v1.Snapshots/View", &view).await?;
        Ok(answer.mounts)
    }

    /// Gives both back. If it cannot, the lease does it later.
    async fn remove(self) {
        let snapshot = SnapshotRemove {
            snapshotter: self.snapshotter.clone(),
            key: self.id.clone(),
        };
        let _ = self
            .ask::<Nothing>("snapshots.v1.Snapshots/Remove", &snapshot)
            .await;
        let lease = LeaseDelete {
            id: self.id.clone(),
        };
        let _ = self.ask::<Nothing>("leases.v1.Leases/Delete", &lease).await;
    }

    async fn ask<Answer: Message + Default>(
        &self,
        method: &str,
        request: &impl Message,
    ) -> io::Result<Answer> {
        let connection = tokio::net::UnixStream::connect(&self.containerd).await?;
        let path = format!("/containerd.services.{method}");
        let headers = [
            ("containerd-namespace", NAMESPACE),
            ("containerd-lease", &self.id),
        ];
        let mut answer = Answer::default();
        hidecore_grpc::call(connection, &path, &headers, request, |message| {
            answer = message;
            true
        })
        .await?;
        Ok(answer)
    }
}

/// `2026-12-22T00:11:07Z`, as containerd reads it.
pub(crate) fn rfc3339(time: SystemTime) -> String {
    let since = time.duration_since(SystemTime::UNIX_EPOCH);
    let seconds = since.unwrap_or_default().as_secs();
    let (days, second) = ((seconds / 86_400) as i64, seconds % 86_400);
    // Days to a date in the Gregorian calendar, from March on, so that a leap
    // day is a year's last.
    let day = days + 719_468;
    let era = day.div_euclid(146_097);
    let of_era = day.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let from_march = (5 * of_year + 2) / 153;
    let date = of_year - (153 * from_march + 2) / 5 + 1;
    let month = if from_march < 10 {
        from_march + 3
    } else {
        from_march - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{date:02}T{:02}:{:02}:{:02}Z",
        second / 3600,
        second / 60 % 60,
        second % 60
    )
}

// containerd's messages: only the fields used here.

#[derive(Clone, PartialEq, Message)]
struct Nothing {}

#[derive(Clone, PartialEq, Message)]
struct LeaseCreate {
    #[prost(string, tag = "1")]
    id: String,
    #[prost(map = "string, string", tag = "3")]
    labels: std::collections::HashMap<String, String>,
}

#[derive(Clone, PartialEq, Message)]
struct LeaseDelete {
    #[prost(string, tag = "1")]
    id: String,
}

#[derive(Clone, PartialEq, Message)]
struct ViewSnapshot {
    #[prost(string, tag = "1")]
    snapshotter: String,
    #[prost(string, tag = "2")]
    key: String,
    #[prost(string, tag = "3")]
    parent: String,
}

#[derive(Clone, PartialEq, Message)]
struct SnapshotRemove {
    #[prost(string, tag = "1")]
    snapshotter: String,
    #[prost(string, tag = "2")]
    key: String,
}

#[derive(Clone, PartialEq, Message)]
struct SnapshotMounts {
    #[prost(message, repeated, tag = "1")]
    mounts: Vec<Mount>,
}

#[derive(Clone, PartialEq, Message)]
struct Mount {
    #[prost(string, tag = "1")]
    kind: String,
    #[prost(string, tag = "2")]
    source: String,
    #[prost(string, repeated, tag = "4")]
    options: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_of_the_last_layer() {
        assert_eq!(chain(&[]), None);
        // nginx:alpine's first layers, and what containerd calls the second.
        let layers = [
            "sha256:75f1d9657d880da5f75298e8f40e9928bb6e260c50d26f97af196845307e3064",
            "sha256:2497589433b196e119cd5ce52f55e6af38c49f7dc4523cef3497d43a989935ae",
        ]
        .map(str::to_owned);
        assert_eq!(chain(&layers[..1]).as_ref(), Some(&layers[0]));
        assert_eq!(
            chain(&layers).unwrap(),
            "sha256:9389d9443c7d071b2860ded6645fb9e6dcaffda0a55182a0a3b1bc4826a014dc"
        );
    }

    #[test]
    fn times_for_containerd() {
        let at = |seconds: u64| rfc3339(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds));
        assert_eq!(at(0), "1970-01-01T00:00:00Z");
        assert_eq!(at(951_782_399), "2000-02-28T23:59:59Z");
        assert_eq!(at(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(at(1_798_761_599), "2026-12-31T23:59:59Z");
        assert_eq!(at(1_798_761_600), "2027-01-01T00:00:00Z");
    }
}
