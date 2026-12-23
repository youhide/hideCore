//! Which of this computer's folders containers can have: those in `[shares]`, and what is
//! in them. Docker makes an empty folder in the place of any other, inside of the engine,
//! and the container starts without the user's files. So whoever can, says it before.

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

/// The shared folders, by their paths for the engine.
pub struct Shared(Vec<PathBuf>);

impl Shared {
    pub fn of(config: &Config, paths: &Paths) -> Self {
        let folders = config.shares.paths.iter().map(|path| paths.expand(path));
        Self(folders.filter_map(|folder| there(&folder)).collect())
    }

    /// Whether the engine is to have it. That it does not find it says nothing then: it may
    /// have been made a moment ago.
    fn has(&self, path: &Path) -> bool {
        self.0.iter().any(|folder| path.starts_with(folder))
    }

    /// Whether this, by its path for the engine, is the user's on this computer and not
    /// shared. It looks at the disk.
    pub fn lacks(&self, folder: &str) -> bool {
        let path = plain(Path::new(folder));
        let of_system = SYSTEM.iter().any(|system| path.starts_with(system));
        !of_system && !self.has(&path) && here(&path).is_some_and(|path| path.exists())
    }

    /// What is wrong with giving a container this folder, by its path on this computer. It
    /// looks at the disk.
    pub fn refusal(&self, folder: &str) -> Option<String> {
        match there(Path::new(folder)).as_deref().map(Path::to_str) {
            None => Some(format!(
                "{folder} is on no drive of this computer, and containers can have no other \
                 folders"
            )),
            Some(Some(there)) if self.lacks(there) => Some(why(there)),
            Some(_) => None,
        }
    }
}

/// What to do about one that is not shared, by its path for the engine.
pub fn why(folder: &str) -> String {
    let path = here(Path::new(folder)).unwrap_or_else(|| folder.into());
    format!(
        "{} is on this computer, but not shared with containers. Add it, or a folder it is \
         in, in Settings, Shared folders, and start hideCore again",
        path.display()
    )
}

/// Without `..` and the like, as Docker reads it.
fn plain(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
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

/// Where the engine has a folder of this computer.
#[cfg(not(windows))]
fn there(folder: &Path) -> Option<PathBuf> {
    Some(folder.to_owned())
}

#[cfg(windows)]
fn there(folder: &Path) -> Option<PathBuf> {
    crate::drives::into_box(folder.to_str()?).map(Into::into)
}

/// Where this computer has a folder of the engine's.
#[cfg(not(windows))]
fn here(folder: &Path) -> Option<PathBuf> {
    Some(folder.to_owned())
}

#[cfg(windows)]
fn here(folder: &Path) -> Option<PathBuf> {
    let folder = folder.to_str()?.replace('\\', "/");
    crate::drives::out_of_box(&folder).map(Into::into)
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    #[test]
    fn what_is_here_and_not_shared() {
        let home = tempfile::tempdir().unwrap();
        // Not by a link, as the temporary folder is on a Mac.
        let home = home.path().canonicalize().unwrap();
        for folder in ["shared/app", "shared-not", "other"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        let shared = Shared(vec![home.join("shared")]);
        let lacks = |folder: &str| shared.lacks(home.join(folder).to_str().unwrap());
        for folder in ["shared", "shared/app", "shared/not/yet", "nowhere"] {
            assert!(!lacks(folder), "{folder}");
        }
        for folder in ["other", "shared-not", "shared/../other"] {
            assert!(lacks(folder), "{folder}");
        }
        // Of the system, or its root.
        for folder in ["/etc", "/dev/null", "/usr/bin/env"] {
            assert!(!lacks(folder), "{folder}");
        }
        let other = home.join("other");
        let why = shared.refusal(other.to_str().unwrap()).unwrap();
        assert!(why.contains(other.to_str().unwrap()) && why.contains("Shared folders"));
        assert_eq!(shared.refusal(home.join("shared").to_str().unwrap()), None);
    }

    #[test]
    fn the_shares_are_as_the_user_wrote_them() {
        let config = Config::parse("[shares]\npaths = ['~', '/srv/code']\n").unwrap();
        let shared = Shared::of(&config, &Paths::for_home(Path::new("/home/ana")));
        assert!(shared.has(Path::new("/home/ana/shop")) && shared.has(Path::new("/srv/code")));
        assert!(!shared.has(Path::new("/srv")) && !shared.has(Path::new("/home/anabel")));
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_is_not_shared_or_on_no_drive() {
        let home = tempfile::tempdir().unwrap();
        for folder in ["shared", "other"] {
            std::fs::create_dir(home.path().join(folder)).unwrap();
        }
        let path = |name: &str| home.path().join(name).display().to_string();
        let shared = Shared(vec![there(&home.path().join("shared")).unwrap()]);
        assert_eq!(shared.refusal(&path("shared")), None);
        let why = shared.refusal(&path("other")).unwrap();
        assert!(why.contains("Shared folders"), "{why}");
        let why = shared.refusal(r"\\server\share").unwrap();
        assert!(why.contains("on no drive"), "{why}");
    }
}
