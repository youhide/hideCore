//! The file by which a Linux desktop opens the app at login, for its item in the tray
//! (ADR 0035): `io.github.youhide.hidecore.desktop` in the user's autostart folder.
//!
//! It is the user's as soon as they change it, as their desktop's settings do to turn it
//! off, and then nothing here touches it. One that they deleted does not come back, until
//! they turn the start at login off and on again: a note tells it from one that was
//! never there.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::paths::Paths;

const NAME: &str = "io.github.youhide.hidecore.desktop";
/// Tells the app that nobody opened it.
pub const AT_LOGIN: &str = "--at-login";

pub struct Autostart {
    file: PathBuf,
    /// Holds where the file was put.
    note: PathBuf,
}

impl Autostart {
    /// The current user's.
    pub fn current(paths: &Paths) -> Self {
        let folder = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|folder| folder.is_absolute())
            .unwrap_or_else(|| paths.expand("~/.config"));
        Self::new(&folder, paths)
    }

    fn new(config: &Path, paths: &Paths) -> Self {
        Self {
            file: config.join("autostart").join(NAME),
            note: paths.run_dir.join("autostart"),
        }
    }

    /// Has the desktop open `program` at login.
    pub fn put(&self, program: &Path) -> io::Result<()> {
        let text = entry(program)?;
        match read(&self.file)? {
            Some(now) if now == text => {}
            Some(now) if !is_ours(&now) => return Ok(()),
            // The user deleted it.
            None if self.noted()?.as_deref() == Some(&self.file) => return Ok(()),
            _ => {
                fs::create_dir_all(self.file.parent().expect("the autostart folder"))?;
                fs::write(&self.file, text)?;
            }
        }
        fs::create_dir_all(self.note.parent().expect("the folder for what runs"))?;
        fs::write(&self.note, self.file.as_os_str().as_encoded_bytes())
    }

    /// Takes the file away, for as long as hideCore is stopped.
    pub fn take(&self) -> io::Result<()> {
        // Who asks now may have another folder in the environment.
        let file = self.noted()?.unwrap_or_else(|| self.file.clone());
        if read(&file)?.is_some_and(|now| is_ours(&now)) {
            fs::remove_file(&file)?;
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

    fn noted(&self) -> io::Result<Option<PathBuf>> {
        Ok(read(&self.note)?.map(PathBuf::from))
    }
}

/// `None` where there is no such file.
fn read(file: &Path) -> io::Result<Option<String>> {
    match fs::read(file) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn remove(file: &Path) -> io::Result<()> {
    match fs::remove_file(file) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The whole file. `TryExec` has the desktop pass over it once the program is gone.
fn entry(program: &Path) -> io::Result<String> {
    let path = program
        .to_str()
        .filter(|path| !path.contains(char::is_control))
        .ok_or_else(|| {
            io::Error::other(format!(
                "a desktop cannot open a program called {}",
                program.display()
            ))
        })?;
    // What stands between quotes, and then what a value of any kind escapes.
    let mut quoted = String::new();
    for letter in path.chars() {
        if matches!(letter, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(letter);
    }
    let quoted = quoted.replace('%', "%%").replace('\\', "\\\\");
    let plain = path.replace('\\', "\\\\");
    Ok(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=hideCore\n\
         Comment=Containers and Linux machines, from the tray\n\
         Exec=\"{quoted}\" {AT_LOGIN}\n\
         TryExec={plain}\n\
         Icon=io.github.youhide.hidecore\n\
         Terminal=false\n\
         StartupNotify=false\n"
    ))
}

/// Whether nobody changed it since it was written here, for whichever program. A version
/// that writes another text has to know this one too.
fn is_ours(text: &str) -> bool {
    let program = text.lines().find_map(|line| line.strip_prefix("TryExec="));
    program.is_some_and(|program| {
        let program = program.replace("\\\\", "\\");
        entry(Path::new(&program)).is_ok_and(|ours| ours == text)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct User {
        _home: tempfile::TempDir,
        autostart: Autostart,
    }

    fn user() -> User {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(home.path());
        User {
            autostart: Autostart::new(&home.path().join("config"), &paths),
            _home: home,
        }
    }

    impl User {
        fn has(&self) -> Option<String> {
            read(&self.autostart.file).unwrap()
        }

        fn put(&self, program: &str) {
            self.autostart.put(Path::new(program)).unwrap();
        }
    }

    #[test]
    fn it_comes_moves_and_goes() {
        let user = user();
        user.autostart.take().unwrap();
        user.put("/usr/lib/hidecore/bin/hidecore-ui");
        let text = user.has().unwrap();
        assert!(text.contains("\nExec=\"/usr/lib/hidecore/bin/hidecore-ui\" --at-login\n"));
        // From a package to an AppImage.
        user.put("/home/ana/.hidecore/app/bin/hidecore-ui");
        assert!(user.has().unwrap().contains("/ana/"));
        user.autostart.take().unwrap();
        assert_eq!(user.has(), None);
        // Stopped, and started again.
        user.put("/a");
        assert!(user.has().is_some());
        user.autostart.turn_off().unwrap();
        assert!(user.has().is_none() && !user.autostart.note.exists());
    }

    #[test]
    fn what_the_user_changed_is_theirs() {
        for line in ["Hidden=true\n", "X-GNOME-Autostart-enabled=false\n"] {
            let user = user();
            user.put("/a");
            let changed = user.has().unwrap() + line;
            fs::write(&user.autostart.file, &changed).unwrap();
            user.put("/b");
            user.autostart.take().unwrap();
            user.autostart.turn_off().unwrap();
            user.put("/a");
            assert_eq!(user.has(), Some(changed));
        }
    }

    #[test]
    fn what_the_user_deleted_stays_away_until_they_ask() {
        let user = user();
        user.put("/a");
        fs::remove_file(&user.autostart.file).unwrap();
        user.put("/a");
        assert_eq!(user.has(), None);
        // hideCore stops and starts.
        user.autostart.take().unwrap();
        user.put("/a");
        assert_eq!(user.has(), None);
        user.autostart.turn_off().unwrap();
        user.put("/a");
        assert!(user.has().is_some());
    }

    #[test]
    fn it_is_taken_from_where_it_was_put() {
        let user = user();
        user.put("/a");
        let elsewhere = Autostart {
            file: user.autostart.file.with_file_name("other"),
            note: user.autostart.note.clone(),
        };
        elsewhere.take().unwrap();
        assert_eq!(user.has(), None);
    }

    #[test]
    fn a_program_with_an_odd_path() {
        let text = entry(Path::new(r#"/home/ana/100% "$x" \ y/ui"#)).unwrap();
        assert!(
            text.contains(r#"Exec="/home/ana/100%% \\"\\$x\\" \\\\ y/ui" --at-login"#),
            "{text}"
        );
        assert!(is_ours(&text));
        assert!(entry(Path::new("/a\nHidden=true")).is_err());
        assert!(!is_ours("") && !is_ours("TryExec=/a\n"));
    }
}
