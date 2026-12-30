//! The engine and its environments, as clients see them.
//!
//! The guest runs *environments*: isolated system containers sharing one
//! kernel (ADR 0005). Docker is the first; Linux machines are more of them.

use serde::{Deserialize, Serialize};

use crate::desktop::NoWindows;
use crate::guest::Protocol;
use crate::kubernetes::Kubernetes;
use crate::machine::Machine;
use crate::room::RoomLeft;
use crate::usb::Usb;

/// Where the engine host (the VM on macOS) is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineState {
    Stopped,
    Starting,
    Running,
    /// Paused because nothing used it, and the next connection resumes it; or because this
    /// computer's disk is full ([`RoomLeft::None`]).
    Frozen,
    Stopping,
}

impl EngineState {
    /// Whether a client's request can be served without starting anything.
    pub fn is_up(self) -> bool {
        matches!(self, Self::Running | Self::Frozen)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EnvironmentKind {
    /// `dockerd` and `containerd`. Always present.
    Docker,
    /// A Linux machine, such as `ubuntu`.
    Machine { distro: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Environment {
    /// Unique, and the name in `<name>.hidecore.localhost`.
    pub name: String,
    #[serde(flatten)]
    pub kind: EnvironmentKind,
    pub running: bool,
}

/// What `hidecore status` shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub state: EngineState,
    pub environments: Vec<Environment>,
    /// The Linux machines, as the guest last said.
    #[serde(default)]
    pub machines: Vec<Machine>,
    /// Why some of them may be missing, for the user (ADR 0037, 2).
    #[serde(default)]
    pub machines_trouble: Option<String>,
    /// The whole computers, on macOS (ADR 0042).
    #[serde(default)]
    pub computers: Vec<crate::computer::Computer>,
    /// The port of the names under `hidecore.localhost`. `None` without them.
    #[serde(default)]
    pub domains: Option<u16>,
    /// The same over HTTPS, if the user set it up.
    #[serde(default)]
    pub https: Option<Https>,
    /// The ports of containers that nothing answers on here.
    #[serde(default)]
    pub lost_ports: Vec<LostPort>,
    /// The certificates of this computer that the engine trusts (ADR 0032). Only in the
    /// answer to `status`, and not where that is turned off.
    #[serde(default)]
    pub certificates: Option<Certificates>,
    /// The text of `config.toml` as the daemon read it at its start: what is
    /// in use, whatever the file says since.
    #[serde(default)]
    pub config: Option<String>,
    /// The controllers of cgroups that this computer does not give the engine, on Linux
    /// ([`crate::cgroups::missed`]).
    #[serde(default)]
    pub lacking: Vec<String>,
    /// The most files that this computer lets a program of the engine open, on Linux
    /// ([`crate::open_files::too_few`]).
    #[serde(default)]
    pub most_files: Option<u64>,
    /// This computer has a `/dev/kvm` that refuses containers, on Linux
    /// ([`crate::kvm::REFUSED`]).
    #[serde(default)]
    pub kvm_refuses: bool,
    /// Why Linux machines cannot run virtual machines here. `None`: they can, or nobody knows
    /// before the engine runs.
    #[serde(default)]
    pub lacks_kvm: Option<crate::kvm::Lacks>,
    /// The engine does not run because its disk is giving space back ([`crate::disk`]).
    #[serde(default)]
    pub compacting: bool,
    /// What is left on this computer's disk, where the engine's is.
    #[serde(default)]
    pub room: RoomLeft,
    /// What a start that takes long waits for.
    #[serde(default)]
    pub waits: Option<String>,
    /// Why the engine does not run though nobody stopped it, until it runs again.
    #[serde(default)]
    pub fell: Option<Fell>,
    /// Why Linux programs cannot open windows here, on Linux (ADR 0040).
    #[serde(default)]
    pub no_windows: Option<NoWindows>,
    /// What the VM costs this computer. Only in the answer to `status`: it
    /// changes all the time, and `watch` tells what changes now and then.
    #[serde(default)]
    pub vm: Option<VmUsage>,
    #[serde(default)]
    pub kubernetes: Kubernetes,
    #[serde(default)]
    pub usb: Usb,
}

/// How the engine came to stand still without being asked to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fell {
    /// It ran, and ended by itself.
    Ended,
    /// Why it could not start.
    DidNotStart(String),
}

/// The certificates that were added to this computer, and that the engine has too.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Certificates {
    /// Whose they are, in order.
    pub names: Vec<String>,
    /// The registries that have files of their own in `certs.d`.
    #[serde(default)]
    pub registries: Vec<String>,
    /// The computer has others by now, which the engine takes when it starts next.
    pub changed: bool,
}

/// A port that a container publishes and this computer did not give it, or not
/// on every address.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LostPort {
    pub port: u16,
    pub protocol: Protocol,
    pub why: Lost,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Lost {
    /// Another program has it.
    Taken,
    /// The system keeps it from its users, as Linux does below 1024.
    Kept,
    Other {
        error: String,
    },
}

/// Whether the names answer over HTTPS too (ADR 0027).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Https {
    On {
        port: u16,
    },
    /// It was asked for, and this is in the way.
    Failed {
        why: String,
    },
}

/// What the VM's own process uses of the host, everything in it included.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmUsage {
    /// Bytes.
    pub memory: u64,
    /// Nanoseconds of processor time since the VM started.
    pub cpu: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environments_on_the_wire() {
        let machine = Environment {
            name: "ubuntu".into(),
            kind: EnvironmentKind::Machine {
                distro: "ubuntu".into(),
            },
            running: false,
        };
        let json = serde_json::to_string(&machine).unwrap();
        assert_eq!(
            json,
            r#"{"name":"ubuntu","kind":"machine","distro":"ubuntu","running":false}"#
        );
        assert_eq!(serde_json::from_str::<Environment>(&json).unwrap(), machine);
    }

    #[test]
    fn frozen_counts_as_up() {
        assert!(EngineState::Frozen.is_up());
        assert!(EngineState::Running.is_up());
        assert!(!EngineState::Starting.is_up());
        assert!(!EngineState::Stopped.is_up());
    }
}
