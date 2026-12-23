//! The value `hideCore` under the user's `Run` key: a command line that Windows runs at each
//! login. Turned off in Windows' settings, it stays where it is, and Windows remembers that
//! elsewhere: nothing here undoes it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use windows_registry::{CURRENT_USER, Key};

use super::{AT_LOGIN, read, remove};
use crate::paths::Paths;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "hideCore";

/// What the registry answers where there is nothing of a name.
const NOT_FOUND: u32 = 0x8007_0002;

pub struct Autostart {
    key: String,
    /// Holds what was put there.
    note: PathBuf,
}

impl Autostart {
    /// The current user's.
    pub fn current(paths: &Paths) -> Self {
        Self::new(RUN, paths)
    }

    fn new(key: &str, paths: &Paths) -> Self {
        Self {
            key: key.to_owned(),
            note: paths.run_dir.join("autostart"),
        }
    }

    /// Has Windows open `program` at login.
    pub fn put(&self, program: &Path) -> io::Result<()> {
        let line = line(program)?;
        let noted = read(&self.note)?;
        match self.value()? {
            Some(now) if now == line => {}
            Some(now) if !is_ours(&now) => return Ok(()),
            // The user deleted it.
            None if noted.is_some() => return Ok(()),
            _ => self.key()?.set_string(NAME, &line)?,
        }
        if noted.as_deref() == Some(&line) {
            return Ok(());
        }
        fs::create_dir_all(self.note.parent().expect("the folder for what runs"))?;
        fs::write(&self.note, line)
    }

    /// Takes it away, for as long as hideCore is stopped.
    pub fn take(&self) -> io::Result<()> {
        if self.value()?.is_some_and(|now| is_ours(&now)) {
            self.key()?.remove_value(NAME)?;
            remove(&self.note)?;
        }
        Ok(())
    }

    /// Takes it away because the user wants no start at login. If they want one again,
    /// it comes back also where they had deleted it.
    pub fn turn_off(&self) -> io::Result<()> {
        self.take()?;
        remove(&self.note)
    }

    fn key(&self) -> io::Result<Key> {
        Ok(CURRENT_USER.create(&self.key)?)
    }

    fn value(&self) -> io::Result<Option<String>> {
        let value = CURRENT_USER
            .open(&self.key)
            .and_then(|key| key.get_string(NAME));
        match value {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.code().0.cast_unsigned() == NOT_FOUND => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

/// What Windows is to run. No path has a quote in it there.
fn line(program: &Path) -> io::Result<String> {
    let program = program.to_str().ok_or_else(|| {
        io::Error::other(format!(
            "Windows cannot open a program called {}",
            program.display()
        ))
    })?;
    Ok(format!("\"{program}\" {AT_LOGIN}"))
}

/// Whether it opens a hideCore at login, wherever that one is.
fn is_ours(line: &str) -> bool {
    let program = line
        .strip_prefix('"')
        .and_then(|line| line.strip_suffix(&format!("\" {AT_LOGIN}")));
    program.is_some_and(|program| program.ends_with(r"\hidecore-ui.exe"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = r"C:\Users\ana\AppData\Local\Programs\hideCore\bin\hidecore-ui.exe";

    /// A key of the test's own: the user's is not touched.
    struct User {
        _home: tempfile::TempDir,
        autostart: Autostart,
    }

    fn user(name: &str) -> User {
        let home = tempfile::tempdir().unwrap();
        let key = format!(r"Software\hideCore-test-{name}-{}", std::process::id());
        User {
            autostart: Autostart::new(&key, &Paths::for_home(home.path())),
            _home: home,
        }
    }

    impl User {
        fn has(&self) -> Option<String> {
            self.autostart.value().unwrap()
        }

        fn put(&self, program: &str) {
            self.autostart.put(Path::new(program)).unwrap();
        }
    }

    impl Drop for User {
        fn drop(&mut self) {
            let _ = CURRENT_USER.remove_tree(&self.autostart.key);
        }
    }

    #[test]
    fn it_comes_moves_and_goes() {
        let user = user("moves");
        user.autostart.take().unwrap();
        user.put(APP);
        assert_eq!(user.has(), Some(format!("\"{APP}\" --at-login")));
        user.put(r"D:\hideCore\bin\hidecore-ui.exe");
        assert!(user.has().unwrap().starts_with("\"D:"));
        user.autostart.take().unwrap();
        assert_eq!(user.has(), None);
        // Stopped, and started again.
        user.put(APP);
        assert!(user.has().is_some());
        user.autostart.turn_off().unwrap();
        assert!(user.has().is_none() && !user.autostart.note.exists());
    }

    #[test]
    fn what_the_user_changed_is_theirs() {
        let user = user("changed");
        user.put(APP);
        let changed = format!("\"{APP}\"");
        user.autostart
            .key()
            .unwrap()
            .set_string(NAME, &changed)
            .unwrap();
        user.put(APP);
        user.autostart.take().unwrap();
        user.autostart.turn_off().unwrap();
        assert_eq!(user.has(), Some(changed));
    }

    #[test]
    fn what_the_user_deleted_stays_away_until_they_ask() {
        let user = user("deleted");
        user.put(APP);
        user.autostart.key().unwrap().remove_value(NAME).unwrap();
        user.put(APP);
        assert_eq!(user.has(), None);
        // hideCore stops and starts.
        user.autostart.take().unwrap();
        user.put(APP);
        assert_eq!(user.has(), None);
        user.autostart.turn_off().unwrap();
        user.put(APP);
        assert!(user.has().is_some());
    }
}
