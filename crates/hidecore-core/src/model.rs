//! The engine and its environments, as clients see them.
//!
//! The guest runs *environments*: isolated system containers sharing one
//! kernel (ADR 0005). Docker is the first; Linux machines are more of them.

use serde::{Deserialize, Serialize};

/// Where the engine host (the VM on macOS) is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineState {
    Stopped,
    Starting,
    Running,
    /// Paused because nothing used it; the next connection resumes it.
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
    /// The port of the names under `hidecore.localhost`. `None` without them.
    #[serde(default)]
    pub domains: Option<u16>,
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
