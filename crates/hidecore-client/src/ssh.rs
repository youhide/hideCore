//! `ssh` to the machines (ADR 0023, 6): the way there, and the one line in the
//! user's `~/.ssh/config`, which only the user's word puts there.

use std::fs;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::path::{Path, PathBuf};

use hidecore_core::protocol::{ClientMessage, ServerMessage};

use crate::control::Client;

/// Joins `input` and `output` to an SSH server in a machine, which is started if
/// it does not run, until that closes the connection.
pub fn proxy(
    mut client: Client,
    machine: String,
    mut input: impl Read + Send + 'static,
    output: &mut dyn Write,
) -> io::Result<()> {
    match client.ask(&ClientMessage::Ssh { machine })? {
        ServerMessage::Done => {}
        _ => return Err(io::Error::other("the daemon answered something else")),
    }
    output.write_all(&client.take_early())?;
    output.flush()?;
    let mut from = client.stream;
    let mut to = from.try_clone()?;
    // Ends with the program.
    std::thread::spawn(move || {
        let _ = io::copy(&mut input, &mut to);
        let _ = to.shutdown(Shutdown::Write);
    });
    let mut buffer = vec![0; 64 << 10];
    loop {
        match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(read) => {
                output.write_all(&buffer[..read])?;
                output.flush()?;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// The user's configuration of `ssh`, and ours, which it can include.
pub struct Config {
    home: PathBuf,
    /// The user's.
    pub file: PathBuf,
    ours: PathBuf,
}

impl Config {
    /// `data` is hideCore's folder.
    pub fn new(home: &Path, data: &Path) -> Self {
        Self {
            home: home.to_owned(),
            file: home.join(".ssh").join("config"),
            ours: data.join("ssh").join("config"),
        }
    }

    /// The line that includes ours.
    pub fn line(&self) -> String {
        let path = match self.ours.strip_prefix(&self.home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => self.ours.display().to_string(),
        };
        // On Windows `ssh` takes both, and `\` is also how it escapes.
        let path = match std::path::MAIN_SEPARATOR {
            '/' => path,
            separator => path.replace(separator, "/"),
        };
        if path.contains(char::is_whitespace) {
            format!("Include \"{path}\"")
        } else {
            format!("Include {path}")
        }
    }

    /// Whether the user's file includes ours.
    pub fn is_set_up(&self) -> io::Result<bool> {
        Ok(self.includes(&self.read()?))
    }

    fn read(&self) -> io::Result<String> {
        match fs::read(&self.file) {
            // Its comments may be in any encoding.
            Ok(text) => Ok(String::from_utf8_lossy(&text).into_owned()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(error),
        }
    }

    fn includes(&self, text: &str) -> bool {
        for line in text.lines() {
            let line = line.trim();
            let end = line.find(|c: char| c.is_whitespace() || c == '=');
            let (word, rest) = line.split_at(end.unwrap_or(line.len()));
            match &*word.to_ascii_lowercase() {
                // From here on it is only for some hosts.
                "host" | "match" => return false,
                "include" => {
                    let rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '=');
                    if paths_in(rest).any(|path| self.is_ours(path)) {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    }

    fn is_ours(&self, path: &str) -> bool {
        match path.strip_prefix("~/") {
            Some(rest) => self.home.join(rest) == self.ours,
            None => Path::new(path) == self.ours,
        }
    }

    /// Puts the line at the top of the user's file, where it is for every host,
    /// and leaves the rest as it is.
    pub fn set_up(&self) -> io::Result<()> {
        if self.is_set_up()? {
            return Ok(());
        }
        let folder = self.file.parent().expect("in ~/.ssh");
        if !folder.exists() {
            fs::create_dir_all(folder)?;
            private(folder, 0o700)?;
        }
        // It may be a link to where the user keeps such files: that one changes.
        let file = match self.file.canonicalize() {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if self.file.is_symlink() {
                    return Err(io::Error::other(format!(
                        "{} is a link to a file that is not there",
                        self.file.display()
                    )));
                }
                self.file.clone()
            }
            Err(error) => return Err(error),
        };
        let mut text = format!("{}\n", self.line()).into_bytes();
        let old = match fs::read(&file) {
            Ok(old) => Some(old),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if let Some(old) = old.as_ref().filter(|old| !old.is_empty()) {
            text.push(b'\n');
            text.extend(old);
        }
        let new = file.with_file_name("config.hidecore-new");
        let written = (|| {
            fs::write(&new, &text)?;
            match old {
                Some(_) => fs::set_permissions(&new, fs::metadata(&file)?.permissions())?,
                None => private(&new, 0o600)?,
            }
            fs::rename(&new, &file)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&new);
        }
        written
    }
}

/// The paths after `Include`, some of them in quotes.
fn paths_in(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text.trim();
    std::iter::from_fn(move || {
        rest = rest.trim_start();
        if rest.is_empty() || rest.starts_with('#') {
            return None;
        }
        let (path, after) = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
            None => rest.split_once(char::is_whitespace).unwrap_or((rest, "")),
        };
        rest = after;
        Some(path)
    })
}

#[cfg(unix)]
fn private(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn private(_: &Path, _: u32) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(home: &Path) -> Config {
        Config::new(home, &home.join(".hidecore"))
    }

    #[test]
    fn knows_its_line() {
        let config = config(Path::new("/Users/ana"));
        assert_eq!(config.line(), "Include ~/.hidecore/ssh/config");
        for with in [
            "Include ~/.hidecore/ssh/config",
            "# mine\n\n  include = \"/Users/ana/.hidecore/ssh/config\"\nHost x\n",
            "Include other ~/.hidecore/ssh/config # all\n",
        ] {
            assert!(config.includes(with), "{with}");
        }
        for without in [
            "",
            "#Include ~/.hidecore/ssh/config",
            "Include ~/.hidecore/ssh/config2",
            // Only for that host.
            "Host x\n  Include ~/.hidecore/ssh/config",
            "Match all\nInclude ~/.hidecore/ssh/config",
        ] {
            assert!(!config.includes(without), "{without}");
        }
    }

    #[test]
    fn a_new_file_has_only_the_line() {
        let home = tempfile::tempdir().unwrap();
        let config = config(home.path());
        assert!(!config.is_set_up().unwrap());
        config.set_up().unwrap();
        assert!(config.is_set_up().unwrap());
        let text = fs::read_to_string(&config.file).unwrap();
        assert_eq!(text, "Include ~/.hidecore/ssh/config\n");
    }

    #[cfg(unix)]
    #[test]
    fn the_rest_stays_as_it_is_also_behind_a_link() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let config = config(home.path());
        fs::create_dir(home.path().join(".ssh")).unwrap();
        fs::create_dir(home.path().join("dotfiles")).unwrap();
        let real = home.path().join("dotfiles").join("ssh");
        // Not all of it is UTF-8.
        let old = b"# caf\xe9\nHost work\n  User ana\n".to_vec();
        fs::write(&real, &old).unwrap();
        private(&real, 0o640).unwrap();
        std::os::unix::fs::symlink(&real, &config.file).unwrap();
        for _ in 0..2 {
            config.set_up().unwrap();
            let expected = [b"Include ~/.hidecore/ssh/config\n\n", &*old].concat();
            assert_eq!(fs::read(&real).unwrap(), expected);
        }
        assert!(config.file.is_symlink());
        let mode = fs::metadata(&real).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
        let left: Vec<_> = fs::read_dir(real.parent().unwrap()).unwrap().collect();
        assert_eq!(left.len(), 1);
    }
}
