//! What the daemon on Windows and the launcher in hideCore's own WSL distribution tell
//! each other (ADR 0033, 2 and 3): lines of JSON on the standard input and output of the
//! `wsl.exe` that holds the launcher. When its input ends the launcher ends, and the box
//! with it: a daemon that is killed leaves nothing behind.

use serde::{Deserialize, Serialize};

use crate::model::VmUsage;

/// The distribution's name, for this user of the computer.
pub const DISTRIBUTION: &str = "hidecore";

/// The one program that the distribution was imported with. It hardly ever changes, since
/// importing anew would delete what the user has: it unpacks a base system
/// ([`INSTALL`]) and hands everything else over to the program that came with that.
pub const LAUNCHER: &str = "/hidecore-launch";

/// The user in the distribution whose the box is, and the group. It is nobody's in another
/// distribution: they share the kernel, which counts watches and processes by user.
pub const OWNER: u32 = 2_000_000_000;

/// `LAUNCHER install NAME`: the length of `pasta` as eight bytes, the big end first, then
/// `pasta` and then the packed base system, on its input.
pub const INSTALL: &str = "install";

/// `LAUNCHER hold NAME`: runs the box of the base system `NAME`.
pub const HOLD: &str = "hold";

/// `launcher_of(NAME) room`: says in one line what the distribution's disk holds ([`Room`]).
pub const ROOM: &str = "room";

/// The same, once Windows was told which of its blocks are free. How far that is comes before, in
/// lines of [`Trimming`]. It ends when nobody reads them any more.
pub const TRIM: &str = "trim";

/// The same as [`ROOM`], once it has read what ext4 knows of every file and folder: their names,
/// owners and sizes, but not what is in them.
pub const LOOK: &str = "look";

/// The launcher that came with the base system `name`, for what the one that was imported
/// may be too old to know. Nobody but root can write it.
pub fn launcher_of(name: &str) -> String {
    format!("/hidecore/guest/{name}/hidecore-launch")
}

/// What is in the distribution's disk, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    pub used: u64,
    /// How much was told to be free, by [`TRIM`].
    pub trimmed: Option<u64>,
    /// How many errors ext4 has ever found in it. `None` where that is not to be known.
    #[serde(default)]
    pub errors: Option<u64>,
    /// How many files and folders could not be read, by [`LOOK`], for a damage to the disk.
    #[serde(default)]
    pub damaged: Option<u64>,
}

/// How much of the disk was gone through, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trimming {
    pub done: u64,
    pub total: u64,
}

/// A folder of the computer that the box sees.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    /// Its path on Windows.
    pub here: String,
    /// Its path in the box.
    pub there: String,
}

/// What the daemon says. [`Ask::Start`] is the first, and each has one answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Ask {
    Start {
        shares: Vec<Folder>,
        /// The most memory the box may hold, in bytes.
        memory: Option<u64>,
        /// How many processors' time it may take.
        cpus: Option<u32>,
        /// What the VM of a Mac reads on its kernel's command line
        /// ([`crate::guest::BootConfig`]).
        boot: String,
    },
    /// Freezes the box: no processor, its memory kept.
    Pause,
    Resume,
    Usage,
    /// Whether Linux is to write soon what it is given for hideCore's disk ([`crate::room::Haste`]).
    Haste {
        on: bool,
    },
}

/// What the launcher answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Answer {
    /// There is no base system of that name yet.
    Missing,
    /// The box runs, and its agent answers at this place.
    Ready {
        place: Place,
        /// Whether the box has a `/dev/kvm`.
        #[serde(default)]
        kvm: bool,
        /// How much Linux keeps to be written later, in bytes, as long as it is not to make haste.
        #[serde(default)]
        keeps: u64,
    },
    Done,
    Usage {
        /// `None` where the kernel does not count for the box.
        usage: Option<VmUsage>,
    },
    Failed {
        why: String,
    },
}

/// Where the box's agent is reached.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "over", rename_all = "snake_case")]
pub enum Place {
    /// Over vsock. All distributions share the VM's ports, so the launcher takes free ones.
    Vsock {
        /// The VM's ID, as Windows knows it.
        vm: String,
        /// Each of the agent's ports, and the one that stands for it.
        ports: Vec<(u32, u32)>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_the_wire() {
        let place = Place::Vsock {
            vm: "id".into(),
            ports: vec![(1024, 50_123)],
        };
        let ready = serde_json::to_string(&Answer::Ready {
            place,
            kvm: true,
            keeps: 7,
        })
        .expect("serializes");
        assert_eq!(
            ready,
            r#"{"type":"ready","place":{"over":"vsock","vm":"id","ports":[[1024,50123]]},"kvm":true,"keeps":7}"#
        );
        let back: Answer = serde_json::from_str(&ready).expect("parses");
        assert!(
            matches!(back, Answer::Ready { place: Place::Vsock { ports, .. }, .. } if ports == [(1024, 50_123)])
        );
        let usage = r#"{"type":"usage"}"#;
        assert_eq!(
            serde_json::from_str::<Ask>(usage).expect("parses"),
            Ask::Usage
        );
    }
}
