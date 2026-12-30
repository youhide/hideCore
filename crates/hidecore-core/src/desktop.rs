//! Windows of Linux programs on this computer's desktop (ADR 0040): where the box has the
//! sockets that open them, and why there may be none.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Where programs find the folder with the socket, in a machine and in the engine, from
/// where a container is given it.
pub const PLACE: &str = "/run/hidecore/windows";

/// What the socket is called in there.
pub const SOCKET: &str = "wayland-0";

/// The same for X11 programs, which know it as `/tmp/.X11-unix`, and the socket of the screen `:0`.
/// Not below [`PLACE`]: those who share an X server can read each other's keys, and who was given
/// the way for Wayland was not given that.
pub const X11_PLACE: &str = "/run/hidecore/x11";
pub const X11_SOCKET: &str = "X0";

/// Whom a socket is for. Each has one of its own, by which the desktop knows them.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum For {
    /// The containers that are given the folder.
    Containers,
    Machine(String),
}

impl For {
    /// Its folder, below the one with all of them.
    pub fn folder(&self, all: &Path) -> PathBuf {
        match self {
            Self::Containers => all.join("containers"),
            Self::Machine(name) => all.join("machines").join(name),
        }
    }
}

/// Why programs cannot open windows here, though the user would have them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NoWindows {
    /// Nobody is at a desktop, or it has only X11.
    NoDesktop,
    /// It gives a program more than windows, and has no way to give less.
    NoLimits,
    /// The engine has no place for the sockets.
    NoPlace,
    Failed {
        error: String,
    },
}

impl fmt::Display for NoWindows {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDesktop => f.write_str(
                "Linux programs cannot open windows: no desktop with Wayland is running here.",
            ),
            Self::NoLimits => f.write_str(
                "Linux programs cannot open windows: this desktop has no way to keep a program \
                 from the screen and the keyboard. Settings can allow it all the same.",
            ),
            Self::NoPlace => f.write_str(
                "Linux programs cannot open windows: XDG_RUNTIME_DIR, the folder of a login, is \
                 not known here.",
            ),
            Self::Failed { error } => write!(f, "Linux programs cannot open windows: {error}"),
        }
    }
}

/// Programs with windows, where the guest has a compositor of ours and somebody on the host shows
/// what it says (ADR 0040, 5).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Windows {
    /// Whether programs find a socket at all.
    pub on: bool,
    /// How many are connected, from containers and machines. While one is, the guest is in use:
    /// it neither pauses nor stops.
    pub programs: u32,
    /// Somebody is to show windows: a program came and nobody did. It stays until
    /// [`StreamTarget::Desktop`](crate::guest::StreamTarget::Desktop) is opened, so that a daemon
    /// that connects anew hears of it too.
    ///
    /// Each time it is another number, and once is enough for each. When who showed them goes,
    /// this is `None` whatever programs are left: the next one to come sets it again, and not
    /// those that the user has just quit.
    pub waits: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neither_way_is_part_of_the_other() {
        let (wayland, x11) = (Path::new(PLACE), Path::new(X11_PLACE));
        assert!(!x11.starts_with(wayland) && !wayland.starts_with(x11));
    }

    #[test]
    fn a_machine_cannot_have_the_folder_of_the_containers() {
        let all = Path::new("/all");
        let machine = For::Machine("containers".into());
        assert_ne!(machine.folder(all), For::Containers.folder(all));
    }
}
