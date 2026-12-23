//! What the daemon tells the launcher of a box: on Linux the user's own
//! namespaces take the VM's place (ADR 0028).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// A box, as `hidecore-guest box` is asked for one: this, as JSON, is its only
/// argument.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spec {
    /// The guest's base system, unpacked. It belongs to the user.
    pub base: PathBuf,
    /// What is kept: what the VM has on its data disk.
    pub data: PathBuf,
    /// Only the box's: where its root is put together and its sockets are.
    pub run: PathBuf,
    /// An empty cgroup that the box may do with as it likes.
    pub cgroup: PathBuf,
    /// The program that carries its network.
    pub pasta: PathBuf,
    /// The most memory it may hold, in bytes. `None`: what the computer has.
    pub memory: Option<u64>,
    /// How many processors' time it may take. `None`: all of them.
    pub cpus: Option<u32>,
    /// The ports that Docker chooses from by itself. It looks whether one is taken
    /// only in the box, so they are not among those the computer gives its own
    /// connections. `None`: the kernel's.
    pub ports: Option<(u16, u16)>,
    /// What the VM reads on its kernel's command line
    /// ([`crate::guest::BootConfig`]).
    pub boot: String,
    /// Whether the box must not reach a computer around its VM (ADR 0033): nothing in it
    /// can then make a socket of vsock, by any way.
    #[serde(default)]
    pub sealed: bool,
    /// Where the shares are once more for machines, if they are to have others than the
    /// containers (ADR 0033, 5): a folder with each at its own path in it.
    #[serde(default)]
    pub machines: Option<PathBuf>,
}

/// The first of what a box that did not start complained of in `console`, which is the
/// nearest to the cause.
pub fn first_complaint(console: &Path) -> Option<String> {
    let console = std::fs::read_to_string(console).ok()?;
    let mut said = console
        .lines()
        .filter_map(|line| Some(line.split_once(": box: ")?.1.to_owned()));
    said.next()
}

/// Why a box did not start, from what it wrote to `console`.
pub fn why(console: &Path) -> String {
    first_complaint(console)
        .unwrap_or_else(|| "the box ended without saying why: see `hidecore logs --vm`".to_owned())
}

/// The folder of [`Spec::run`] with the agent's sockets, one for each port it
/// has in the VM.
pub const DOOR: &str = "door";

/// The socket for `port` in the folder `door`.
pub fn socket(door: &Path, port: u32) -> PathBuf {
    door.join(format!("{port}.sock"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_start_says_the_first_cause() {
        let console = tempfile::NamedTempFile::new().unwrap();
        assert!(why(console.path()).contains("hidecore logs"));
        let said = "hidecore-guest [1.2]: box: no newuidmap on this computer\n\
                    hidecore-guest [1.3]: box: failed to fill whole buffer\n";
        std::fs::write(console.path(), said).unwrap();
        assert_eq!(why(console.path()), "no newuidmap on this computer");
    }
}
