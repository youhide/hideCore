//! hideCore's folder of commands, `~/.hidecore/bin`, on the `PATH` of the user's
//! terminals (ADR 0030): on a computer without a `docker`, hideCore brings one, and
//! it has to be there by its name.
//!
//! One line at the end of the file that the user's shell reads at its start does
//! that, at the end of the `PATH`: whatever else the user installs comes first. It
//! is written once. Who takes it out does not get it back.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// What marks the line as hideCore's.
const MARK: &str = "# hideCore's commands";

/// How long the user's shell may take to say what it finds.
const PATIENCE: Duration = Duration::from_secs(5);

/// What was done about it, in hideCore's folder.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Done {
    /// The file that has the line, or had it.
    file: Option<PathBuf>,
}

fn done_file(data_dir: &Path) -> PathBuf {
    data_dir.join("terminal.json")
}

fn done(data_dir: &Path) -> Option<Done> {
    let text = fs::read_to_string(done_file(data_dir)).ok()?;
    Some(serde_json::from_str(&text).unwrap_or_default())
}

/// The folder on the terminals' `PATH`.
pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("bin")
}

/// How the user's terminals find `docker`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// Without hideCore's help.
    Already,
    /// Through hideCore's line, in terminals opened from now on. `new` says that
    /// it was written just now.
    Ours { new: bool },
    /// Not at all: the user took the line out, or has a shell that hideCore does
    /// not know.
    No,
}

/// Sees to it that the terminals find each of `commands`, which are in hideCore's
/// folder.
pub fn offer(data_dir: &Path, home: &Path, commands: &[&str]) -> io::Result<Found> {
    let shell = std::env::var_os("SHELL").map(PathBuf::from);
    let Some(shell) = shell.filter(|shell| shell.is_absolute()) else {
        return Ok(Found::No);
    };
    offer_to(&shell, data_dir, home, commands)
}

fn offer_to(shell: &Path, data_dir: &Path, home: &Path, commands: &[&str]) -> io::Result<Found> {
    let before = done(data_dir);
    if let Some(done) = &before
        && done.file.as_deref().is_some_and(has_line)
    {
        return Ok(Found::Ours { new: false });
    }
    if finds(shell, commands) {
        return Ok(Found::Already);
    }
    let Some(startup) = Startup::of(shell, home).filter(|_| before.is_none()) else {
        return Ok(Found::No);
    };
    startup.add(&folder(data_dir), home)?;
    let done = Done {
        file: Some(startup.file),
    };
    let text = serde_json::to_string(&done).map_err(io::Error::other)?;
    crate::config::save(&done_file(data_dir), &text)?;
    Ok(Found::Ours { new: true })
}

/// Whether the line is where hideCore put it. It reads one file.
pub fn is_on(data_dir: &Path) -> bool {
    done(data_dir)
        .and_then(|done| done.file)
        .is_some_and(|file| has_line(&file))
}

/// Takes the line out again, and nothing else. A next start writes it anew, unless
/// the user had taken it out.
pub fn withdraw(data_dir: &Path) -> io::Result<()> {
    let Some(file) = done(data_dir).and_then(|done| done.file) else {
        return Ok(());
    };
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !text.contains(MARK) {
        return Ok(());
    }
    let left: String = text
        .split_inclusive('\n')
        .filter(|line| !line.contains(MARK))
        .collect();
    if left.is_empty() {
        fs::remove_file(&file)?;
    } else {
        // In its place: it may be a link into the folder of the user's own settings.
        fs::write(&file, left)?;
    }
    fs::remove_file(done_file(data_dir))
}

fn has_line(file: &Path) -> bool {
    fs::read_to_string(file).is_ok_and(|text| text.contains(MARK))
}

/// Whether a new terminal finds all of `commands` by itself. The app, opened from the
/// desktop, does not know the terminal's `PATH`, so the user's shell says it.
fn finds(shell: &Path, commands: &[&str]) -> bool {
    let ask: Vec<_> = commands
        .iter()
        .map(|command| format!("command -v {command}"))
        .collect();
    let asked = Command::new(shell)
        .args([
            "-l",
            "-c",
            &format!("{} >/dev/null", ask.join(" >/dev/null && ")),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut asked) = asked else {
        return false;
    };
    let end = Instant::now() + PATIENCE;
    loop {
        match asked.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
            // The line does no harm where it was not needed.
            _ => {
                let _ = asked.kill();
                let _ = asked.wait();
                return false;
            }
        }
    }
}

/// The file a shell reads at its start, and what to say in it.
struct Startup {
    file: PathBuf,
    fish: bool,
}

impl Startup {
    /// `None` for a shell that hideCore does not know.
    fn of(shell: &Path, home: &Path) -> Option<Self> {
        // Terminals open login shells on a Mac, and others on Linux.
        let mac = cfg!(target_os = "macos");
        let (file, fish) = match shell.file_name()?.to_str()? {
            "zsh" => {
                let folder = std::env::var_os("ZDOTDIR").map(PathBuf::from);
                let folder = folder.filter(|folder| folder.is_absolute());
                let folder = folder.unwrap_or_else(|| home.to_owned());
                (folder.join(if mac { ".zprofile" } else { ".zshrc" }), false)
            }
            "bash" if mac => {
                // bash reads only the first of these.
                let files = [".bash_profile", ".bash_login", ".profile"];
                let files = files.map(|file| home.join(file));
                let there = files.iter().find(|file| file.exists());
                (there.unwrap_or(&files[0]).clone(), false)
            }
            "bash" => (home.join(".bashrc"), false),
            "fish" => (home.join(".config/fish/conf.d/hidecore.fish"), true),
            _ => return None,
        };
        Some(Self { file, fish })
    }

    fn add(&self, bin: &Path, home: &Path) -> io::Result<()> {
        // From the home folder on, as such files are often shared by computers.
        let bin = match bin.strip_prefix(home) {
            Ok(inside) => format!("$HOME/{}", inside.display()),
            Err(_) => bin.display().to_string(),
        };
        let line = if self.fish {
            format!("fish_add_path --global --append --path \"{bin}\" {MARK}\n")
        } else {
            format!("export PATH=\"$PATH:{bin}\" {MARK}\n")
        };
        if let Some(folder) = self.file.parent() {
            fs::create_dir_all(folder)?;
        }
        let before = match fs::read(&self.file) {
            Ok(before) => before,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.file)?;
        let unended = before.last().is_some_and(|last| *last != b'\n');
        file.write_all(format!("{}{line}", if unended { "\n" } else { "" }).as_bytes())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    /// A shell by the name of `name` that finds commands only on the `PATH` that its
    /// startup file makes.
    fn shell(folder: &Path, name: &str) -> PathBuf {
        let shell = folder.join(name);
        fs::write(
            &shell,
            "#!/bin/sh\nshift\nPATH=/nowhere exec /bin/sh \"$@\"\n",
        )
        .unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).unwrap();
        shell
    }

    #[test]
    fn the_line_is_written_once_and_taken_back() {
        let root = tempfile::tempdir().unwrap();
        let (home, data) = (root.path().join("home"), root.path().join("home/.hidecore"));
        fs::create_dir_all(folder(&data)).unwrap();
        let bash = shell(root.path(), "bash");
        let startup = Startup::of(&bash, &home).unwrap().file;
        // The user's file is a link, and does not end its last line.
        let own = root.path().join("dotfiles");
        fs::write(&own, "alias ll='ls -l'").unwrap();
        symlink(&own, &startup).unwrap();

        let offer = || offer_to(&bash, &data, &home, &["docker"]).unwrap();
        assert_eq!(offer(), Found::Ours { new: true });
        assert_eq!(offer(), Found::Ours { new: false });
        assert!(is_on(&data));
        let text = fs::read_to_string(&own).unwrap();
        assert_eq!(
            text,
            format!("alias ll='ls -l'\nexport PATH=\"$PATH:$HOME/.hidecore/bin\" {MARK}\n")
        );
        // It does what it is for.
        let docker = folder(&data).join("docker");
        fs::write(&docker, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
        let found = Command::new("/bin/sh")
            .args(["-c", ". \"$1\"; command -v docker", "sh"])
            .arg(&own)
            .env("HOME", &home)
            .env("PATH", "/nowhere")
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(found.stdout).unwrap().trim(),
            docker.to_str().unwrap()
        );

        withdraw(&data).unwrap();
        withdraw(&data).unwrap();
        assert_eq!(fs::read_to_string(&own).unwrap(), "alias ll='ls -l'\n");
        assert!(startup.is_symlink());
        // Back again; then the user takes it out, and it stays out.
        assert_eq!(offer(), Found::Ours { new: true });
        fs::write(&own, "").unwrap();
        assert_eq!(offer(), Found::No);
        withdraw(&data).unwrap();
        assert_eq!(offer(), Found::No);
        assert!(!is_on(&data));
    }

    #[test]
    fn nothing_is_written_where_nothing_is_missing_or_known() {
        let root = tempfile::tempdir().unwrap();
        let (home, data) = (root.path().join("home"), root.path().join("home/.hidecore"));
        fs::create_dir_all(&home).unwrap();
        let bash = shell(root.path(), "bash");
        let found = offer_to(&bash, &data, &home, &["cd"]).unwrap();
        assert_eq!(found, Found::Already);
        let other = shell(root.path(), "nu");
        let found = offer_to(&other, &data, &home, &["docker"]).unwrap();
        assert_eq!(found, Found::No);
        assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
        // A file that hideCore made goes with the line.
        let fish = shell(root.path(), "fish");
        let found = offer_to(&fish, &data, &home, &["docker"]).unwrap();
        assert_eq!(found, Found::Ours { new: true });
        withdraw(&data).unwrap();
        let folder = home.join(".config/fish/conf.d");
        assert_eq!(fs::read_dir(folder).unwrap().count(), 0);
    }
}
