//! Which of this computer's folders containers can have: those in `[shares]`, and what is
//! in them. Docker makes an empty folder in the place of any other, inside of the engine,
//! and the container starts without the user's files. So whoever can, says it before.

#[cfg(windows)]
mod folders;
#[cfg(not(windows))]
mod unix;

use std::io::ErrorKind;
use std::path::Path;

use crate::config::Config;
use crate::paths::Paths;

#[cfg(windows)]
pub use folders::{Folders, path_here};
#[cfg(not(windows))]
use unix::Folders;

/// The shared folders: those that the engine has, and those that it gets.
pub struct Shared {
    now: Folders,
    soon: Option<Folders>,
}

impl Shared {
    /// By the settings that the engine began with.
    pub fn of(config: &Config, paths: &Paths) -> Self {
        Self {
            now: Folders::new(config, paths),
            soon: None,
        }
    }

    /// By the settings as they are by now, too: the engine has those once it starts again.
    pub fn soon(self, config: &Config, paths: &Paths) -> Self {
        Self {
            soon: Some(Folders::new(config, paths)),
            ..self
        }
    }

    /// The name to ask Docker by for what the user calls `folder`, or what is wrong with
    /// giving it to a container. It looks at the disk.
    pub fn find(&self, folder: &str) -> Result<String, String> {
        #[cfg(not(windows))]
        let here = folder.to_owned();
        #[cfg(windows)]
        let here = match place(folder)? {
            Place::Engine(path) => return Ok(path),
            Place::Here(path) => path,
        };
        if is_missing(&here) {
            // Any other may be one inside of the engine.
            let is_ours = cfg!(windows) || self.now.has(&here) || self.will_have(&here);
            return match is_ours {
                true => Err(format!("{folder} is not there")),
                false => Ok(here),
            };
        }
        if let Some(name) = self.now.name(&here) {
            return Ok(name);
        }
        match self.refusal(&here, folder) {
            Some(why) => Err(why),
            None => Ok(here),
        }
    }

    /// What is wrong with giving a container what Docker is asked for by the path `there`,
    /// which is one for the engine: that it is the user's on this computer, and not shared.
    /// One that is not there is not wrong, as Docker makes those. It looks at the disk.
    pub fn refuses(&self, there: &str) -> Option<String> {
        #[cfg(not(windows))]
        let here = there.to_owned();
        #[cfg(windows)]
        let here = crate::drives::out_of_box(there)?;
        if is_missing(&here) || self.now.has(&here) {
            return None;
        }
        self.refusal(&here, &here)
    }

    /// Of one that is there and that the engine does not have, by what the user calls it.
    fn refusal(&self, here: &str, folder: &str) -> Option<String> {
        if self.will_have(here) {
            return Some(format!(
                "The engine does not have {folder} yet. It is shared once hideCore starts again"
            ));
        }
        if Folders::is_free(here) {
            return None;
        }
        Some(format!(
            "{folder} is on this computer, but not shared with containers. Add it, or a folder \
             it is in, in Settings, Shared folders, and start hideCore again"
        ))
    }

    fn will_have(&self, here: &str) -> bool {
        let soon = self.soon.as_ref();
        soon.is_some_and(|soon| soon.has(here))
    }
}

/// Where a path that the user wrote leads.
#[cfg(windows)]
enum Place {
    /// To this computer, by its own path.
    Here(String),
    /// Into the engine.
    Engine(String),
}

#[cfg(windows)]
fn place(folder: &str) -> Result<Place, String> {
    use crate::drives;

    /// As it is written in Git's shell, which takes one `/` for a folder of its own.
    const SOCKET: &str = "//var/run/docker.sock";
    if folder == SOCKET {
        return Ok(Place::Engine(folder[1..].to_owned()));
    }
    // By its path in the box, or in any of Windows' ways.
    let there = drives::into_box(folder);
    if let Some(here) = drives::out_of_box(there.as_deref().unwrap_or(folder)) {
        return Ok(Place::Here(here));
    }
    if folder.starts_with('/') && !folder.starts_with("//") {
        return Ok(Place::Engine(folder.to_owned()));
    }
    Err(format!(
        "{folder} is on no drive of this computer, and containers can have no other folders"
    ))
}

/// Whether nothing is there. What cannot be looked at is.
fn is_missing(path: &str) -> bool {
    // A link leads where the engine has it lead.
    let found = Path::new(path).symlink_metadata();
    found.is_err_and(|error| matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory))
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    fn shared(folders: &[&Path]) -> Config {
        let mut config = Config::default();
        config.shares.paths = folders
            .iter()
            .map(|folder| folder.to_str().unwrap().to_owned())
            .collect();
        config
    }

    #[test]
    fn what_is_here_and_not_shared() {
        let home = tempfile::tempdir().unwrap();
        // Not by a link, as the temporary folder is on a Mac.
        let home = home.path().canonicalize().unwrap();
        for folder in ["shared/app", "shared-not", "other", "later"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        std::os::unix::fs::symlink("/in/the/engine", home.join("shared/link")).unwrap();
        let paths = Paths::for_home(&home);
        let now = shared(&[&home.join("shared")]);
        let shared = Shared::of(&now, &paths).soon(&shared(&[&home.join("later")]), &paths);
        let find = |folder: &str| shared.find(home.join(folder).to_str().unwrap());
        for folder in [
            "shared",
            "shared/app",
            "shared/link",
            "shared/../shared/app",
        ] {
            let name = home.join(folder).to_str().unwrap().to_owned();
            assert_eq!(find(folder), Ok(name), "{folder}");
        }
        for folder in ["other", "shared-not", "shared/../other"] {
            let why = find(folder).unwrap_err();
            assert!(why.contains("Settings, Shared folders"), "{why}");
        }
        assert!(find("later").unwrap_err().contains("starts again"));
        // What Docker is asked for: it makes what is not there.
        let refuses = |folder: &str| shared.refuses(home.join(folder).to_str().unwrap());
        for folder in ["shared", "shared/app", "shared/not/yet", "nowhere", "/etc"] {
            assert_eq!(refuses(folder), None, "{folder}");
        }
        assert!(
            refuses("other")
                .unwrap()
                .contains("Settings, Shared folders")
        );
        assert!(refuses("later").unwrap().contains("starts again"));
        for folder in ["shared/not/yet", "later/not"] {
            assert!(find(folder).unwrap_err().ends_with(" is not there"));
        }
        // Of the system, its root, or for all we know in the engine.
        for folder in ["/etc", "/dev/null", "/var/run/docker.sock", "/no/such"] {
            assert_eq!(shared.find(folder).as_deref(), Ok(folder));
        }
        assert_eq!(
            find("nowhere").as_deref().ok(),
            home.join("nowhere").to_str()
        );
    }

    #[test]
    fn the_shares_are_as_the_user_wrote_them() {
        let config = Config::parse("[shares]\npaths = ['~', '/srv/code']\n").unwrap();
        let shared = Folders::new(&config, &Paths::for_home(Path::new("/home/ana")));
        assert!(shared.has("/home/ana/shop") && shared.has("/srv/code"));
        assert!(!shared.has("/srv") && !shared.has("/home/anabel"));
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn shared(folders: &[&str]) -> Config {
        let mut config = Config::default();
        config.shares.paths = folders.iter().map(|&folder| folder.to_owned()).collect();
        config
    }

    #[test]
    fn a_folder_of_this_computer() {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().canonicalize().unwrap();
        let home = home.to_str().unwrap().trim_start_matches(r"\\?\");
        for name in [r"Shop\src", "other", "later"] {
            std::fs::create_dir_all(format!(r"{home}\{name}")).unwrap();
        }
        let at = |name: &str| format!(r"{home}\{name}");
        let paths = Paths::for_home(Path::new(home));
        let shared = Shared::of(&shared(&["~/Shop"]), &paths).soon(&shared(&["~/later"]), &paths);
        // Whatever it is called, Docker is asked for the name that its share has.
        let source = at(r"Shop\src");
        for name in [
            source.clone(),
            source.to_uppercase(),
            source.to_lowercase(),
            source.replace('\\', "/"),
            format!(r"\\?\{source}"),
            at(r"other\..\Shop\.\src"),
            crate::drives::into_box(&source).unwrap(),
        ] {
            assert_eq!(shared.find(&name).as_deref(), Ok(&*source), "{name}");
        }
        for name in ["other", r"Shop\..\other", ""] {
            let why = shared.find(&at(name)).unwrap_err();
            assert!(why.contains("Settings, Shared folders"), "{why}");
        }
        assert!(
            shared
                .find(&at("later"))
                .unwrap_err()
                .contains("starts again")
        );
        for name in [r"Shop\not", "not"] {
            assert!(
                shared
                    .find(&at(name))
                    .unwrap_err()
                    .ends_with(" is not there")
            );
        }
    }

    #[test]
    fn a_path_of_the_engine_and_one_of_nobody() {
        let shared = Shared::of(
            &Config::default(),
            &Paths::for_home(Path::new(r"C:\Users\ana")),
        );
        for path in ["/var/run/docker.sock", "/etc/localtime", "/proc", "/"] {
            assert_eq!(shared.find(path).as_deref(), Ok(path));
        }
        let socket = shared.find("//var/run/docker.sock");
        assert_eq!(socket.as_deref(), Ok("/var/run/docker.sock"));
        for path in [
            r"\\server\share",
            "//server/share",
            r"\\wsl$\Ubuntu\home",
            r"\\.\pipe\docker_engine",
        ] {
            let why = shared.find(path).unwrap_err();
            assert!(why.contains("on no drive"), "{why}");
        }
    }
}
