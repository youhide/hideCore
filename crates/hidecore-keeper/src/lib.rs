//! Where the key of this computer is kept (ADR 0045, 7): with the system's own keeper,
//! which a container that was given the home folder cannot read.
//!
//! Nothing here asks the user anything. A keeper that would have to ask, or does not
//! answer, is an error and never "there is no key": else a new key would take the place
//! of the old one, and all pairs would be gone.

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::Arc;

pub use hidecore_peers::pairs::Keeper;

// Windows alone needs it, and its tests run everywhere.
#[cfg(any(windows, test))]
mod der;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod record;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;
#[cfg(windows)]
use windows as system;

/// Where a key is, in words for the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Keychain,
    Chip,
    DataProtection,
    SystemdCreds,
    Keyring,
    File,
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Keychain => "the login keychain",
            Self::Chip => "the security chip of this computer",
            Self::DataProtection => "a file that Windows encrypts for your account",
            Self::SystemdCreds => "a file that systemd-creds encrypts",
            Self::Keyring => "the keyring",
            Self::File => "a file in your home folder",
        })
    }
}

/// The keeper of this computer, and what it is.
#[derive(Clone)]
pub struct Kept {
    pub place: Place,
    pub keeper: Arc<dyn Keeper>,
}

impl fmt::Debug for Kept {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "a key in {}", self.place)
    }
}

/// Why there is nowhere to keep a key now. Only Linux has these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// A keyring is there, and not open.
    Locked,
    /// Neither systemd-creds nor a keyring.
    None,
}

impl fmt::Display for Missing {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Locked => "The keyring is locked.",
            Self::None => {
                "This computer has neither systemd-creds nor a keyring to keep the key in."
            }
        })
    }
}

#[derive(Debug)]
pub enum Error {
    Missing(Missing),
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Missing(missing) => missing.fmt(f),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<Missing> for Error {
    fn from(missing: Missing) -> Self {
        Self::Missing(missing)
    }
}

/// The keeper of the key, for `folder`, which is `~/.hidecore/computers`. A file is only
/// used where `file_is_all_right`, which only Linux has a use for.
///
/// It blocks, for some seconds where a system is slow: call it from a thread of its own.
pub fn find(folder: &Path, file_is_all_right: bool) -> Result<Kept, Error> {
    hidecore_platform::files::private_folder(folder)?;
    system::find(folder, file_is_all_right)
}

/// Which computer this is, so that a copy of one is told from it.
pub fn this_computer() -> io::Result<String> {
    system::this_computer()
}

/// How long a system may take to answer.
#[cfg(not(target_os = "linux"))]
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(5);

/// Does `work` on a thread of its own, and waits no longer than [`PATIENCE`]. One that
/// does not come back is left behind: a system's call cannot be stopped.
#[cfg(not(target_os = "linux"))]
fn within<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let (done, answer) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("keeper".into())
        .spawn(move || done.send(work()))?;
    answer.recv_timeout(PATIENCE).unwrap_or_else(|_| {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "The system did not answer in time.",
        ))
    })
}
