//! What hideCore asks containerd, which Docker keeps its images in: Docker's
//! own images under its namespace (ADR 0020), and those that machines are made
//! of under hideCore's (ADR 0023).

use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use prost::Message;
use rustix::fs::{Mode, OFlags, open};
use rustix::mount::{
    FsMountFlags, FsOpenFlags, MountAttrFlags, fsconfig_create, fsconfig_set_flag,
    fsconfig_set_string, fsmount, fsopen,
};
use sha2::{Digest, Sha256};

/// What Docker makes its containers of has the containers' IDs.
pub(crate) async fn mounts_of(
    containerd: &Containerd,
    snapshotter: String,
    container: &str,
) -> io::Result<Vec<Mount>> {
    let snapshot = SnapshotOf {
        snapshotter,
        key: container.to_owned(),
    };
    let method = "snapshots.v1.Snapshots/Mounts";
    let answer: SnapshotMounts = containerd.ask(method, &snapshot).await?;
    Ok(answer.mounts)
}

/// After this, containerd drops a view that nobody dropped.
const LEASE: Duration = Duration::from_secs(24 * 60 * 60);

/// A containerd, and whose things in it.
#[derive(Clone)]
pub(crate) struct Containerd {
    pub socket: PathBuf,
    pub namespace: &'static str,
}

impl Containerd {
    pub async fn ask<Answer: Message + Default>(
        &self,
        method: &str,
        request: &impl Message,
    ) -> io::Result<Answer> {
        self.ask_for(method, request, &[]).await
    }

    async fn ask_for<Answer: Message + Default>(
        &self,
        method: &str,
        request: &impl Message,
        headers: &[(&str, &str)],
    ) -> io::Result<Answer> {
        let mut answer = Answer::default();
        self.stream(method, request, headers, |message| {
            answer = message;
            true
        })
        .await?;
        Ok(answer)
    }

    /// Asks for an answer in many messages, each given to `on` while it says
    /// to go on.
    pub async fn stream<Answer: Message + Default>(
        &self,
        method: &str,
        request: &impl Message,
        headers: &[(&str, &str)],
        on: impl FnMut(Answer) -> bool,
    ) -> io::Result<()> {
        let connection = tokio::net::UnixStream::connect(&self.socket).await?;
        let path = format!("/containerd.services.{method}");
        let namespace = [("containerd-namespace", self.namespace)];
        let headers: Vec<_> = namespace.iter().chain(headers).copied().collect();
        hidecore_grpc::call(connection, &path, &headers, request, on).await
    }
}

/// The name containerd has for an image's files after its last layer: each
/// layer hashed with what is below it (OCI's chain ID).
pub(crate) fn chain(layers: &[String]) -> Option<String> {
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

/// The folder that `mounts` would show, only to be read, mounted nowhere: it goes with
/// what is returned.
pub(crate) fn root_of(mounts: &[Mount], here: fn(&Path) -> PathBuf) -> io::Result<OwnedFd> {
    let unknown = || io::Error::other(format!("a kind of image nobody expected: {mounts:?}"));
    let [mount] = mounts else {
        return Err(unknown());
    };
    let folder = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    if mount.kind == "bind" {
        return Ok(open(here(Path::new(&mount.source)), folder, Mode::empty())?);
    }
    let option = |name: &str| {
        let mut options = mount.options.iter();
        options.find_map(|option| option.strip_prefix(name))
    };
    let layers = option("lowerdir=");
    let (true, Some(layers)) = (mount.kind == "overlay", layers) else {
        return Err(unknown());
    };
    let overlay = fsopen("overlay", FsOpenFlags::FSOPEN_CLOEXEC)?;
    // What a container wrote is over its image, and nothing is written here.
    let written = option("upperdir=");
    // One by one: together they may not fit where mount options go.
    for layer in written.into_iter().chain(layers.split(':')) {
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
pub(crate) struct View {
    containerd: Containerd,
    snapshotter: String,
    id: String,
}

impl View {
    pub fn new(containerd: Containerd, snapshotter: String) -> Self {
        Self {
            containerd,
            snapshotter,
            id: unique(),
        }
    }

    /// Makes the view of `snapshot` and says how to mount it.
    pub async fn mounts(&self, snapshot: &str) -> io::Result<Vec<Mount>> {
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
    pub async fn remove(self) {
        let snapshot = SnapshotOf {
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
        self.containerd
            .ask_for(method, request, &[("containerd-lease", &self.id)])
            .await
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
pub(crate) struct Nothing {}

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
struct SnapshotOf {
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
pub(crate) struct Mount {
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
