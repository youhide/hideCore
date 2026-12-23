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
        /// A folder of hideCore's own, on which the launcher tries whether programs in the
        /// box can hear of changes below the folder that they watch. It is nowhere in the
        /// box.
        trial: Option<Folder>,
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
        /// Whether programs in containers hear of changes below the folder they watch,
        /// and not only in it.
        deep: bool,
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
        let ready =
            serde_json::to_string(&Answer::Ready { place, deep: true }).expect("serializes");
        assert_eq!(
            ready,
            r#"{"type":"ready","place":{"over":"vsock","vm":"id","ports":[[1024,50123]]},"deep":true}"#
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
