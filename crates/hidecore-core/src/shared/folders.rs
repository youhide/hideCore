//! This computer's folders as the box has them on Windows, for containers and machines.
//!
//! Windows has many names for one folder: `C:\USERS`, a short name such as `PROGRA~1`, a
//! junction, a drive that `subst` made. The box has it below `/mnt/c`, by the name that its
//! share has. So each path is made the real one here, once, and then looked for among what is
//! shared: what a machine is not to see is found by whatever name it is shared.

use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::drives;
use crate::paths::Paths;

pub struct Folders {
    /// What the box has: the real folder here, and its path there.
    shared: Vec<(PathBuf, String)>,
}

impl Folders {
    pub fn new(config: &Config, paths: &Paths) -> Self {
        let shared = config.shares.paths.iter().filter_map(|path| {
            let path = paths.expand(path);
            Some((path.canonicalize().ok()?, drives::into_box(path.to_str()?)?))
        });
        Self {
            shared: shared.collect(),
        }
    }

    /// The path in the box. One that is in none of its folders gets the path that it would
    /// have, for the box to say that it is not there.
    pub fn there(&self, path: &str) -> String {
        let real = Path::new(path).canonicalize();
        let real = real.as_deref().unwrap_or(Path::new(path));
        self.inside(real)
            .or_else(|| drives::into_box(real.to_str()?))
            .unwrap_or_else(|| path.to_owned())
    }

    /// The path by which the box has what `there` leads to on this computer, if that is in
    /// a share by another of its names, such as `/mnt/c/USERS/ana`. Windows has one folder
    /// for them all, and the box only the one of the share. Also of one that is not there
    /// yet, which Docker makes. `None` if it is right as it is, or in no share.
    pub fn by_its_share(&self, there: &str) -> Option<String> {
        let is_right = |share: &str| {
            let rest = there.strip_prefix(share);
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        if self.shared.iter().any(|(_, share)| is_right(share)) {
            return None;
        }
        self.inside(&real(Path::new(&drives::out_of_box(there)?)))
    }

    /// The path in the box of a real one that is in one of its folders.
    fn inside(&self, real: &Path) -> Option<String> {
        let shared = self.shared.iter();
        let inner = shared
            .filter_map(|(folder, there)| Some((folder, below(there, folder, real)?)))
            .max_by_key(|(folder, _)| folder.components().count());
        inner.map(|(_, there)| there)
    }

    /// As Docker is asked for a folder that is there: by the name that its share has. `None`
    /// if it is in none.
    pub(super) fn name(&self, folder: &str) -> Option<String> {
        let there = self.inside(&Path::new(folder).canonicalize().ok()?)?;
        Some(path_here(&there))
    }

    pub(super) fn has(&self, folder: &str) -> bool {
        self.name(folder).is_some()
    }

    /// Whether containers may be given it without a share: nothing of this computer.
    pub(super) fn is_free(_: &str) -> bool {
        false
    }

    /// Every path in the box that leads to something of these folders.
    pub fn every(&self, folders: &[PathBuf]) -> Vec<String> {
        let mut every = Vec::new();
        for folder in folders {
            let folder = real(folder);
            for (shared, there) in &self.shared {
                every.extend(below(there, shared, &folder));
                // Shared by itself, or something in it.
                if shared.starts_with(&folder) {
                    every.push(there.clone());
                }
            }
        }
        every.sort();
        every.dedup();
        every
    }
}

/// The path of `folder` in the box, if it is in `shared`, which is `there`.
fn below(there: &str, shared: &Path, folder: &Path) -> Option<String> {
    let mut path = there.to_owned();
    for part in folder.strip_prefix(shared).ok()? {
        path.push('/');
        path.push_str(part.to_str()?);
    }
    Some(path)
}

/// Also of one that is not there yet.
fn real(path: &Path) -> PathBuf {
    path.canonicalize()
        .unwrap_or_else(|_| match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => real(parent).join(name),
            _ => path.to_owned(),
        })
}

/// The path on this computer of one in the box, as people know it.
pub fn path_here(path: &str) -> String {
    drives::out_of_box(path).unwrap_or_else(|| path.to_owned())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::Command;

    use super::*;

    struct World {
        /// By its real name, without `\\?\`.
        home: String,
        _folder: tempfile::TempDir,
        paths: Paths,
    }

    impl World {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let home = folder.path().canonicalize().unwrap().join("The Home");
            fs::create_dir_all(home.join(".hidecore").join("ssh")).unwrap();
            fs::create_dir_all(home.join("Projects").join("One")).unwrap();
            let home = home
                .to_str()
                .unwrap()
                .trim_start_matches(r"\\?\")
                .to_owned();
            Self {
                paths: Paths::for_home(Path::new(&home)),
                home,
                _folder: folder,
            }
        }

        fn folders(&self, shares: &[&str]) -> Folders {
            let mut config = Config::default();
            config.shares.paths = shares.iter().map(|&share| share.to_owned()).collect();
            Folders::new(&config, &self.paths)
        }

        fn at(&self, below: &str) -> String {
            format!(r"{}\{below}", self.home)
        }

        fn hidden(&self, folders: &Folders) -> Vec<String> {
            folders.every(&[self.at(".hidecore").into()])
        }
    }

    fn run(program: &str, args: &[&str]) -> String {
        let output = Command::new(program).args(args).output().unwrap();
        assert!(output.status.success(), "{program} {args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    #[test]
    fn a_folder_has_one_path_in_the_box_whatever_it_is_called() {
        let world = World::new();
        let folders = world.folders(&["~"]);
        let one = drives::into_box(&world.at(r"Projects\One")).unwrap();
        for name in [
            r"Projects\One",
            r"PROJECTS\one",
            "projects/One/",
            r"Projects\.\One",
        ] {
            assert_eq!(folders.there(&world.at(name)), one, "{name}");
        }
        assert_eq!(path_here(&one), world.at(r"Projects\One"));
        // Shared by itself too: either leads to it.
        let folders = world.folders(&["~", "~/Projects"]);
        assert_eq!(folders.there(&world.at(r"Projects\One")), one);
        // What is not shared, not there, or in the box already.
        let folders = world.folders(&["~/Projects"]);
        let other = drives::into_box(&world.at(".hidecore")).unwrap();
        assert_eq!(folders.there(&world.at(".hidecore")), other);
        assert!(folders.there(&world.at("gone")).ends_with("/gone"));
        assert_eq!(folders.there("/mnt/c/src"), "/mnt/c/src");
    }

    #[test]
    fn docker_asks_by_the_name_that_the_share_has() {
        let world = World::new();
        let folders = world.folders(&["~"]);
        let there = |path: &str| drives::into_box(path).unwrap();
        let one = there(&world.at(r"Projects\One"));
        let upper = there(&world.at(r"Projects\One").to_uppercase());
        assert_eq!(folders.by_its_share(&upper), Some(one.clone()));
        // Not there yet: only what is there has a real name.
        let later = format!("{}/later", there(&world.home.to_uppercase()));
        let expected = there(&world.at("later"));
        assert_eq!(folders.by_its_share(&later), Some(expected));
        // Right already. Below a share Windows finds it by any name.
        let below = there(&world.at("PROJECTS"));
        // In none, though its name begins as one does, or in the engine.
        let beside = there(&format!("{} too", world.home));
        for path in [&one, &below, &beside, "/mnt/c", "/var/run/docker.sock"] {
            assert_eq!(folders.by_its_share(path), None, "{path}");
        }
        // The share has the odd name.
        let folders = world.folders(&[&world.home.to_uppercase()]);
        let expected = format!("{}/Projects/One", there(&world.home.to_uppercase()));
        assert_eq!(folders.by_its_share(&one), Some(expected));
    }

    #[test]
    fn hidecores_own_folder_is_found_in_every_share_of_it() {
        let world = World::new();
        let own = drives::into_box(&world.at(".hidecore")).unwrap();
        assert_eq!(world.hidden(&world.folders(&["~"])), [own.as_str()]);
        assert!(world.hidden(&world.folders(&["~/Projects"])).is_empty());
        // A share in another case is there by that name.
        let upper = world.home.to_uppercase();
        let in_upper = format!("{}/.hidecore", drives::into_box(&upper).unwrap());
        assert_eq!(world.hidden(&world.folders(&[&upper])), [in_upper]);
        // It, or a part of it, by itself.
        let ssh = world.at(r".hidecore\SSH");
        let there = drives::into_box(&ssh).unwrap();
        assert_eq!(world.hidden(&world.folders(&[&ssh])), [there]);
        // One that is not there yet.
        let folders = world.folders(&["~"]);
        let later = folders.every(&[world.at(r"PROJECTS\later\wsl").into()]);
        let expected = drives::into_box(&world.at(r"Projects\later\wsl")).unwrap();
        assert_eq!(later, [expected]);
    }

    #[test]
    fn a_junction_leads_where_it_leads() {
        let world = World::new();
        let link = world.at("Projects").replace("The Home", "link");
        let link = Path::new(&link)
            .parent()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        run("cmd", &["/c", "mklink", "/J", &link, &world.home]);
        let folders = world.folders(&[&link]);
        let there = drives::into_box(&link).unwrap();
        assert_eq!(world.hidden(&folders), [format!("{there}/.hidecore")]);
        let one = format!("{there}/Projects/One");
        // By its own name, and through the link.
        assert_eq!(folders.there(&world.at(r"Projects\One")), one);
        assert_eq!(folders.there(&format!(r"{link}\projects\one")), one);
        fs::remove_dir(link).unwrap();
    }

    #[test]
    fn a_short_name_is_the_same_folder() {
        let world = World::new();
        let line = format!("for %I in (\"{}\") do @echo %~sI", world.home);
        let output = {
            use std::os::windows::process::CommandExt;
            Command::new("cmd")
                .arg("/c")
                .raw_arg(line)
                .output()
                .unwrap()
        };
        let short = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if !short.contains('~') {
            // Not every disk makes them.
            return;
        }
        let folders = world.folders(&[&short]);
        let there = drives::into_box(&short).unwrap();
        assert_eq!(world.hidden(&folders), [format!("{there}/.hidecore")]);
        let folders = world.folders(&["~"]);
        let one = drives::into_box(&world.at(r"Projects\One")).unwrap();
        assert_eq!(folders.there(&format!(r"{short}\Projects\One")), one);
    }

    #[test]
    fn a_drive_that_stands_for_a_folder_is_that_folder() {
        let world = World::new();
        // The last letter that is free, for the time of the test.
        let free = ('G'..='Z')
            .rev()
            .find(|drive| !Path::new(&format!(r"{drive}:\")).exists());
        let Some(free) = free else { return };
        let drive = format!("{free}:");
        run("subst", &[&drive, &world.home]);
        let folders = world.folders(&["~"]);
        let one = folders.there(&format!(r"{drive}\Projects\One"));
        let shared = world.folders(&[&format!(r"{drive}\")]);
        let hidden = world.hidden(&shared);
        run("subst", &[&drive, "/D"]);
        assert_eq!(one, drives::into_box(&world.at(r"Projects\One")).unwrap());
        assert_eq!(
            hidden,
            [format!("/mnt/{}/.hidecore", free.to_ascii_lowercase())]
        );
    }
}
