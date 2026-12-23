//! The shared folders on macOS and Linux, where the engine has each by its own path. A link is
//! looked up on the engine's side.

use std::path::{Component, Path, PathBuf};

use crate::config::Config;
use crate::paths::Paths;

/// Of the system, and not of its user. Programs that look at the system ask for them, and
/// go on with an empty one: `/lib/modules`, `/etc/timezone`.
const SYSTEM: [&str; 18] = [
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/lib",
    "/lib32",
    "/lib64",
    "/proc",
    "/run",
    "/sbin",
    "/sys",
    "/usr",
    "/var/cache",
    "/var/lib",
    "/var/log",
    "/var/run",
    "/var/spool",
    "/var/tmp",
];

pub struct Folders(Vec<PathBuf>);

impl Folders {
    pub fn new(config: &Config, paths: &Paths) -> Self {
        let folders = config.shares.paths.iter();
        Self(folders.map(|path| paths.expand(path)).collect())
    }

    pub fn has(&self, folder: &str) -> bool {
        let path = plain(folder);
        self.0.iter().any(|shared| path.starts_with(shared))
    }

    /// As Docker is asked for a folder: as the user wrote it. `None` if it is in none.
    pub fn name(&self, folder: &str) -> Option<String> {
        self.has(folder).then(|| folder.to_owned())
    }

    /// Whether containers may be given it without a share: one of the system, or one that
    /// may be inside of the engine for all that is known here.
    pub fn is_free(folder: &str) -> bool {
        let path = plain(folder);
        SYSTEM.iter().any(|system| path.starts_with(system)) || !path.exists()
    }
}

/// Without `..` and the like, as Docker reads it.
fn plain(path: &str) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in Path::new(path).components() {
        match part {
            Component::ParentDir => {
                plain.pop();
            }
            Component::CurDir => {}
            part => plain.push(part),
        }
    }
    plain
}
