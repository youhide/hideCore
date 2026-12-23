//! hideCore's folders at the end of the user's `PATH`, where the terminals look for `hidecore`
//! and `docker` (ADR 0030): whatever else is installed comes first.
//!
//! They are written once. Who takes them out does not get them back.

use std::env::split_paths;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use hidecore_client::terminal::Found;
use hidecore_platform::windows::tell_of_environment;
use windows_registry::{CURRENT_USER, Type};

/// The key of the user's own variables.
const ENVIRONMENT: &str = "Environment";
const PATH: &str = "Path";

/// What was put there, in hideCore's folder.
fn note(data_dir: &Path) -> PathBuf {
    data_dir.join("path.txt")
}

/// Where the user's terminals are to find `docker`.
pub fn folder(app: &Path, _: &Path) -> PathBuf {
    app.join("docker").join("bin")
}

/// Sees to it that they find `hidecore`, and `docker` where the user has none.
pub fn offer_to_terminals(app: &Path, data_dir: &Path, _: &Path) -> io::Result<Found> {
    let all = std::env::var_os("PATH").unwrap_or_default();
    let found = offer(ENVIRONMENT, &all, app, data_dir)?;
    if found == (Found::Ours { new: true }) {
        tell_of_environment();
    }
    Ok(found)
}

pub fn withdraw(data_dir: &Path) -> io::Result<()> {
    if take(ENVIRONMENT, data_dir)? {
        tell_of_environment();
    }
    Ok(())
}

/// `all` is the `PATH` of this program, which has everybody's folders in it.
fn offer(key: &str, all: &OsStr, app: &Path, data_dir: &Path) -> io::Result<Found> {
    let docker = folder(app, data_dir);
    let bin = app.join("bin");
    let now = read(key)?;
    let theirs = |one: &PathBuf| *one != docker && one.join("docker.exe").is_file();
    let has_docker = split_paths(all)
        .chain(split_paths(&now))
        .any(|one| theirs(&one));
    let is_there = |folder: &str| now.split(';').any(|one| one == folder);
    let noted = noted(data_dir)?;
    if let Some(noted) = &noted {
        let still: Vec<_> = noted.iter().filter(|one| is_there(one)).collect();
        let is_here = |one: &&String| Path::new(one).starts_with(app);
        // Written by a hideCore in another folder: it moved.
        if still.is_empty() || still.iter().all(is_here) {
            return Ok(match still.iter().any(|one| Path::new(one) == docker) {
                true => Found::Ours { new: false },
                false if has_docker => Found::Already,
                false => Found::No,
            });
        }
        take(key, data_dir)?;
    }
    let mut ours = vec![bin];
    if !has_docker {
        ours.push(docker);
    }
    let ours: Vec<_> = ours
        .iter()
        .map(|folder| folder.to_string_lossy().into_owned())
        // The user may have it there by themselves.
        .filter(|folder| !is_there(folder))
        .collect();
    // First: what is written and not noted would stay for ever.
    fs::create_dir_all(data_dir)?;
    fs::write(note(data_dir), ours.join("\n"))?;
    if !ours.is_empty() {
        let mut path = read(key)?;
        for folder in &ours {
            if !path.is_empty() {
                path.push(';');
            }
            path += folder;
        }
        write(key, &path)?;
    }
    Ok(if has_docker {
        Found::Already
    } else {
        Found::Ours { new: true }
    })
}

/// Takes out what was put there, and leaves the rest as it is, to the letter. A next start
/// writes it anew, unless the user had taken it out. Returns whether anything changed.
fn take(key: &str, data_dir: &Path) -> io::Result<bool> {
    let Some(ours) = noted(data_dir)? else {
        return Ok(false);
    };
    let before = read(key)?;
    let is_ours = |one: &str| ours.iter().any(|folder| folder == one);
    let left: Vec<_> = before.split(';').filter(|one| !is_ours(one)).collect();
    let left = left.join(";");
    if left == before && !ours.is_empty() {
        return Ok(false);
    }
    if left != before {
        write(key, &left)?;
    }
    fs::remove_file(note(data_dir))?;
    Ok(left != before)
}

fn noted(data_dir: &Path) -> io::Result<Option<Vec<String>>> {
    match fs::read_to_string(note(data_dir)) {
        Ok(text) => Ok(Some(text.lines().map(str::to_owned).collect())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// As it is written, with the names of other variables in it. Empty where there is none.
fn read(key: &str) -> io::Result<String> {
    const NOT_FOUND: u32 = 0x8007_0002;
    let value = CURRENT_USER.open(key).and_then(|key| key.get_string(PATH));
    match value {
        Err(error) if error.code().0.cast_unsigned() == NOT_FOUND => Ok(String::new()),
        value => Ok(value?),
    }
}

/// Keeps the kind of value it was: only one kind has the names of variables replaced.
fn write(key: &str, path: &str) -> io::Result<()> {
    let key = CURRENT_USER.create(key)?;
    if path.is_empty() {
        key.remove_value(PATH)?;
        return Ok(());
    }
    match key.get_type(PATH) {
        Ok(Type::String) => key.set_string(PATH, path)?,
        _ => key.set_expand_string(PATH, path)?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key of the test's own: the user's is not touched.
    struct User {
        key: String,
        root: tempfile::TempDir,
    }

    impl User {
        fn new(name: &str) -> Self {
            Self {
                key: format!(r"Software\hideCore-test-{name}-{}", std::process::id()),
                root: tempfile::tempdir().unwrap(),
            }
        }

        fn has(&self, path: &str) {
            let key = CURRENT_USER.create(&self.key).unwrap();
            key.set_expand_string(PATH, path).unwrap();
        }

        fn path(&self) -> String {
            read(&self.key).unwrap()
        }

        fn data(&self) -> PathBuf {
            self.root.path().join(".hidecore")
        }

        fn offer(&self, app: &str) -> Found {
            offer(&self.key, OsStr::new(""), Path::new(app), &self.data()).unwrap()
        }

        fn take(&self) -> bool {
            take(&self.key, &self.data()).unwrap()
        }
    }

    impl Drop for User {
        fn drop(&mut self) {
            let _ = CURRENT_USER.remove_tree(&self.key);
        }
    }

    #[test]
    fn it_comes_last_and_leaves_no_trace() {
        for before in ["", r"%USERPROFILE%\bin", r"C:\a;;C:\b;", ";"] {
            let user = User::new("trace");
            if !before.is_empty() {
                user.has(before);
            }
            assert_eq!(user.offer(r"C:\hideCore"), Found::Ours { new: true });
            let ours = r"C:\hideCore\bin;C:\hideCore\docker\bin";
            assert!(user.path().ends_with(ours) && user.path().starts_with(before));
            let written = user.path();
            assert_eq!(user.offer(r"C:\hideCore"), Found::Ours { new: false });
            assert_eq!(user.path(), written);
            assert!(user.take());
            assert_eq!(user.path(), before);
            assert!(!user.take());
        }
    }

    #[test]
    fn the_kind_of_value_stays() {
        let user = User::new("kind");
        let key = CURRENT_USER.create(&user.key).unwrap();
        for kind in [Type::String, Type::ExpandString] {
            user.has("x");
            if kind == Type::String {
                key.set_string(PATH, r"C:\%odd%").unwrap();
            }
            user.offer(r"C:\hideCore");
            assert_eq!(key.get_type(PATH).unwrap(), kind);
            user.take();
            assert_eq!(key.get_type(PATH).unwrap(), kind);
        }
    }

    #[test]
    fn a_docker_that_is_there_stays_the_first() {
        let user = User::new("docker");
        let theirs = user.root.path().join("theirs");
        fs::create_dir(&theirs).unwrap();
        fs::write(theirs.join("docker.exe"), "").unwrap();
        let theirs = theirs.to_string_lossy();
        user.has(&theirs);
        assert_eq!(user.offer(r"C:\hideCore"), Found::Already);
        assert_eq!(user.path(), format!(r"{theirs};C:\hideCore\bin"));
        user.take();
        assert_eq!(user.path(), theirs);
    }

    #[test]
    fn who_takes_it_out_does_not_get_it_back() {
        let user = User::new("out");
        user.has("x");
        user.offer(r"C:\hideCore");
        user.has("x");
        assert_eq!(user.offer(r"C:\hideCore"), Found::No);
        // Also after hideCore left and came back.
        assert!(!user.take());
        assert_eq!(user.offer(r"C:\hideCore"), Found::No);
        assert_eq!(user.path(), "x");
    }

    #[test]
    fn it_follows_a_hidecore_that_moved() {
        let user = User::new("moved");
        user.has("x");
        user.offer(r"C:\hideCore");
        assert_eq!(user.offer(r"D:\hideCore"), Found::Ours { new: true });
        assert_eq!(user.path(), r"x;D:\hideCore\bin;D:\hideCore\docker\bin");
    }

    #[test]
    fn what_the_user_put_there_is_theirs() {
        let user = User::new("theirs");
        let before = r"C:\hideCore\bin;C:\hideCore\docker\bin";
        user.has(before);
        user.offer(r"C:\hideCore");
        user.take();
        assert_eq!(user.path(), before);
    }
}
