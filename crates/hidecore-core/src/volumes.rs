//! How the app has the guest's agent copy volumes as `tar` has them (ADR 0044).
//!
//! The app sends [`ClientMessage::Volume`](crate::protocol::ClientMessage) with a
//! [`VolumeJob`] to the daemon, which passes on what follows between it and the agent, in
//! the frames of [`crate::files`]. A connection does one job. Whoever closes it before its
//! end gives the job up, and then nothing of it stays.

use std::collections::HashMap;
use std::time::Duration;

use crate::machine::Snapshot;
use serde::{Deserialize, Serialize};

/// The files of a tar go in pieces of this many bytes, or fewer.
pub const PIECE: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VolumeJob {
    /// Hands out what is in a volume: [`VolumeReply::Ready`], its tar as data, and
    /// [`VolumeReply::Done`].
    Read { volume: String, gzip: bool },
    /// Makes a volume of a tar: after [`VolumeReply::Ready`] the app sends that as data, and
    /// [`VolumeRequest::End`]. Then comes [`VolumeReply::Done`], or before all of it an error.
    Make { new: NewVolume, gzip: bool },
    /// Makes a volume with all that is in another: [`VolumeReply::Ready`],
    /// [`VolumeReply::At`] now and then, and [`VolumeReply::Done`].
    Duplicate {
        volume: String,
        new: NewVolume,
        /// Also when files change meanwhile.
        as_it_is: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewVolume {
    pub name: String,
    #[serde(default)]
    pub labels: HashMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VolumeRequest {
    /// That was the whole tar.
    End,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VolumeReply {
    Ready,
    At {
        bytes: u64,
    },
    Done {
        /// What changed while it was read, in the words of `tar`.
        changed: Option<String>,
    },
    Error {
        message: String,
    },
}

/// What takes a while with a volume's snapshots (ADR 0051). Answered with
/// [`Progress`](crate::machine::Progress).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SnapshotJob {
    /// Keeps the volume's files as they are, as `snapshot`.
    Take {
        volume: String,
        snapshot: String,
        quiet: Quiet,
    },
    /// Puts the files of `snapshot` in the place of the volume's. The containers that have it are
    /// stopped for that, and started again. A volume that is gone is made again.
    Back {
        volume: String,
        snapshot: String,
        /// The files that go away become a snapshot of this name.
        keep: Option<String>,
    },
    /// Makes a second volume.
    Copy {
        volume: String,
        /// Of this snapshot, or of the volume as it is.
        from: Option<String>,
        to: String,
        quiet: Quiet,
    },
}

/// What may be done to the containers that write to a volume while it is copied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quiet {
    /// They may be paused, if that is [short](is_short).
    #[default]
    Short,
    /// They may be paused, for [`HELD`] at most.
    Pause,
    /// They may be stopped, and are started again.
    Stop,
}

/// The longest that containers are paused for a copy.
pub const HELD: Duration = Duration::from_secs(30);

/// How the message ends of a copy that took longer than [`HELD`].
pub const TOO_LONG: &str = "was not copied within 30 s, and no container is paused for longer";

/// How a step ends that says how many device files a copy does not have.
pub const WITHOUT_DEVICES: &str =
    "device files are missing: the system did not let hideCore make them";

/// Whether containers are paused for a copy of `size` bytes without a question: it is over
/// before anything that waits for them gives up.
pub fn is_short(clones: bool, size: u64) -> bool {
    clones || size <= 1_000_000_000
}

/// Whether a copy of `size` bytes is over within [`HELD`], also on a slow disk.
pub fn is_over_in_time(clones: bool, size: u64) -> bool {
    /// On the slowest Mac that was measured, from the disk to the disk (`docs/spikes/m9-volume-snapshots.md`).
    const A_SECOND: u64 = 130_000_000;
    clones || size <= A_SECOND * HELD.as_secs()
}

/// A volume's files as they were.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeSnapshot {
    #[serde(flatten)]
    pub snapshot: Snapshot,
    #[serde(flatten)]
    pub of: OfVolume,
}

/// What a snapshot says of the volume that it was taken of.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfVolume {
    /// When that volume was made, in seconds since the Unix epoch. One of another time only has
    /// the same name.
    pub made: u64,
    #[serde(default)]
    pub labels: HashMap<String, String>,
    /// The containers that had it then.
    #[serde(default)]
    pub containers: Vec<Program>,
    /// How many device files are missing, which the system did not let hideCore make.
    #[serde(default)]
    pub without_devices: u64,
}

/// What a container runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Program {
    pub container: String,
    /// As it was asked for, such as `postgres:18`.
    pub image: String,
    /// Which one that was.
    pub image_id: String,
}

/// The snapshots of a name, whether there is a volume of it now or not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptVolume {
    pub volume: String,
    /// Whether Docker has it.
    pub is_there: bool,
    /// The oldest first.
    pub snapshots: Vec<VolumeSnapshot>,
}

/// A volume as it is, before something is done with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeNow {
    /// As in [`OfVolume::made`]. `None`: there is no such volume.
    pub made: Option<u64>,
    /// Why there can be no snapshot of it.
    pub refused: Option<String>,
    pub labels: HashMap<String, String>,
    /// Whether a copy shares its blocks, and takes nothing at first.
    pub clones: bool,
    /// What its files take, in bytes.
    pub size: u64,
    /// What may be taken of the disk.
    pub room: u64,
    /// The containers that have it, the oldest first.
    pub containers: Vec<User>,
    pub snapshots: Vec<VolumeSnapshot>,
}

/// A container that has a volume.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    #[serde(flatten)]
    pub runs: Program,
    /// Whether it is up, paused or not.
    pub is_up: bool,
    /// Whether it may write to the volume now.
    pub writes: bool,
    /// Whether Docker deletes it when it stops.
    pub goes: bool,
    /// The other volumes that it can write to.
    pub also: Vec<String>,
}

/// The label with the name of a volume's project.
pub const PROJECT: &str = "com.docker.compose.project";

/// The labels that a second volume has. What says that one belongs to a project, or to a
/// container alone, is not in it: it would be deleted with those.
pub fn labels_of_copy(mut labels: HashMap<String, String>) -> HashMap<String, String> {
    const NOT_COPIED: [&str; 2] = ["com.docker.compose.", "com.docker.volume.anonymous"];
    labels.retain(|label, _| !NOT_COPIED.iter().any(|not| label.starts_with(not)));
    labels
}

/// What a name has to be, for one that is not.
pub const NAMES: &str = "a name has two characters or more: letters without accents, digits, and \
                         after the first also dots, dashes and underscores";

/// Whether Docker takes it, so that it can be part of a request's path.
pub fn is_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() > 1
        && bytes
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_docker_takes() {
        for name in ["data", "shop_db-1.old", "0f"] {
            assert!(is_name(name), "{name}");
        }
        for name in [
            "",
            "a",
            ".hidden",
            "-x",
            "a/b",
            "a b",
            "caf\u{e9}",
            "..",
            "a?x",
        ] {
            assert!(!is_name(name), "{name}");
        }
    }
}
