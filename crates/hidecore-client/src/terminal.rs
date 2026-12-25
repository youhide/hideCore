//! hideCore's folder of commands, `~/.hidecore/bin`, on the `PATH` of the user's
//! terminals (ADR 0030): on a computer without a `docker`, hideCore brings one, and
//! it has to be there by its name.
//!
//! One line at the end of the file that the user's shell reads at its start does
//! that, at the end of the `PATH`: whatever else the user installs comes first. It
//! is written once. Who takes it out does not get it back, unless they ask for it
//! ([`offer_again`]): the file may also have been put back as it was, from a copy.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use windows::{have, kubectl, offer_kubectl, path_in, withdraw_kubectl};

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
    /// There was no such file before.
    made: bool,
    /// Its last line had no end before.
    unended: bool,
    /// The folders that were made for it, the innermost first.
    folders: Vec<PathBuf>,
    /// It was only for `kubectl`, and goes with it.
    for_kubectl: bool,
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

/// A link into a hideCore.app or, on Linux, a folder of hideCore's, even one
/// that moved away.
pub fn is_ours(link: &Path) -> bool {
    fs::read_link(link).is_ok_and(|target| {
        target.components().any(|part| {
            let part = part.as_os_str();
            // Elsewhere such a folder may be anybody's, like a clone of the sources.
            part == "hideCore.app"
                // An AppImage's is in the data folder, `.hidecore`.
                || cfg!(target_os = "linux")
                    && part.to_str().is_some_and(|part| {
                        part.trim_start_matches('.').eq_ignore_ascii_case("hidecore")
                    })
        })
    })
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
    let (shell, path) = terminals(data_dir);
    offer_to(shell.as_deref(), &path, data_dir, home, commands)
}

/// The user's shell, and the `PATH` that it begins with.
fn terminals(data_dir: &Path) -> (Option<PathBuf>, std::ffi::OsString) {
    let shell = std::env::var_os("SHELL").map(PathBuf::from);
    let shell = shell.filter(|shell| shell.is_absolute());
    let path = without(std::env::var_os("PATH").as_deref(), &folder(data_dir));
    (shell, path)
}

/// Whether a new terminal finds `docker`, whoever sees to that.
pub fn have_docker(data_dir: &Path, home: &Path) -> bool {
    have(data_dir, home, "docker")
}

/// Whether a new terminal finds a command. It asks the user's shell, if hideCore knows how.
#[cfg(not(windows))]
pub fn have(data_dir: &Path, home: &Path, command: &str) -> bool {
    let (shell, path) = terminals(data_dir);
    match shell.filter(|shell| Startup::of(shell, home).is_some()) {
        Some(shell) => finds(&shell, &path, &[command]),
        None => are_on(&path, &[command]),
    }
}

/// The `kubectl` that hideCore fetches for who has none.
#[cfg(not(windows))]
pub fn kubectl(data_dir: &Path) -> PathBuf {
    folder(data_dir).join("kubectl")
}

/// As [`offer`], for the `kubectl` that came with Kubernetes.
#[cfg(not(windows))]
pub fn offer_kubectl(data_dir: &Path, home: &Path) -> io::Result<Found> {
    let found = offer(data_dir, home, &["kubectl"])?;
    if let (Found::Ours { new: true }, Some(mut done)) = (found, done(data_dir)) {
        done.for_kubectl = true;
        note(data_dir, &done)?;
    }
    Ok(found)
}

/// Takes a program away, with what is left of a download of it.
pub fn take_away(program: &Path) -> io::Result<()> {
    let old = program.with_extension("old");
    for file in [&program.with_extension("new"), &old, program] {
        match fs::remove_file(file) {
            // Windows lets go of no program that runs, but has it called something else. The next
            // time it is gone.
            Err(_) if cfg!(windows) && file == program && fs::rename(file, &old).is_ok() => {}
            Err(_) if cfg!(windows) && *file == old => {}
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

/// Takes that one away, and the line if it was there for nothing else.
#[cfg(not(windows))]
pub fn withdraw_kubectl(data_dir: &Path) -> io::Result<()> {
    take_away(&kubectl(data_dir))?;
    if done(data_dir).is_some_and(|done| done.for_kubectl) {
        withdraw(data_dir)?;
    }
    Ok(())
}

/// The names of what hideCore brings, as far as they are in its folder.
pub fn commands(data_dir: &Path) -> Vec<&'static str> {
    let bin = folder(data_dir);
    let mut commands = vec!["docker", "hidecore"];
    commands.retain(|command| bin.join(command).exists());
    commands
}

/// As [`offer`], also where the line was there once and is gone: the user asks.
pub fn offer_again(data_dir: &Path, home: &Path) -> io::Result<Found> {
    forget_a_lost_line(data_dir)?;
    offer(data_dir, home, &commands(data_dir))
}

fn forget_a_lost_line(data_dir: &Path) -> io::Result<()> {
    if is_on(data_dir) {
        return Ok(());
    }
    match fs::remove_file(done_file(data_dir)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// `path` without hideCore's folder: the terminal that asks may have it from a line
/// that is gone.
fn without(path: Option<&OsStr>, folder: &Path) -> std::ffi::OsString {
    let folders = std::env::split_paths(path.unwrap_or_default());
    std::env::join_paths(folders.filter(|one| one != folder)).unwrap_or_default()
}

fn offer_to(
    shell: Option<&Path>,
    path: &OsStr,
    data_dir: &Path,
    home: &Path,
    commands: &[&str],
) -> io::Result<Found> {
    let before = done(data_dir);
    if let Some(done) = &before
        && done.file.as_deref().is_some_and(has_line)
    {
        if done.for_kubectl && commands != ["kubectl"] {
            // Now it is for these too, if they are not found without it.
            let found = match shell {
                Some(shell) => finds(shell, path, commands),
                None => are_on(path, commands),
            };
            if !found {
                note(
                    data_dir,
                    &Done {
                        for_kubectl: false,
                        ..before.unwrap_or_default()
                    },
                )?;
            }
        }
        return Ok(Found::Ours { new: false });
    }
    let startup = shell.and_then(|shell| Startup::of(shell, home));
    let found = match shell.filter(|_| startup.is_some()) {
        Some(shell) => finds(shell, path, commands),
        // Another kind of shell may not know how to be asked.
        None => are_on(path, commands),
    };
    if found {
        return Ok(Found::Already);
    }
    let Some(startup) = startup.filter(|_| before.is_none()) else {
        return Ok(Found::No);
    };
    let done = startup.add(&folder(data_dir), home)?;
    note(data_dir, &done)?;
    Ok(Found::Ours { new: true })
}

fn note(data_dir: &Path, done: &Done) -> io::Result<()> {
    let text = serde_json::to_string(done).map_err(io::Error::other)?;
    crate::config::save(&done_file(data_dir), &text)
}

/// Whether the line is where hideCore put it. It reads one file.
pub fn is_on(data_dir: &Path) -> bool {
    done(data_dir)
        .and_then(|done| done.file)
        .is_some_and(|file| has_line(&file))
}

/// Takes the line out again, and leaves the file as it was. A next start writes it
/// anew, unless the user had taken it out.
pub fn withdraw(data_dir: &Path) -> io::Result<()> {
    let Some(done) = done(data_dir) else {
        return Ok(());
    };
    let Some(file) = &done.file else {
        return Ok(());
    };
    let text = match fs::read(file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let Some((mut left, rest)) = around_line(&text) else {
        return Ok(());
    };
    // The end that the last line got for ours to follow, unless the user has written
    // more since.
    if done.unended && rest.is_empty() {
        left = left.strip_suffix(b"\n").unwrap_or(left);
    }
    if done.made && left.is_empty() && rest.is_empty() {
        fs::remove_file(file)?;
        for folder in &done.folders {
            // Not one that has something by now.
            let _ = fs::remove_dir(folder);
        }
    } else {
        // In its place: it may be a link into the folder of the user's own settings.
        fs::write(file, [left, rest].concat())?;
    }
    fs::remove_file(done_file(data_dir))
}

fn has_line(file: &Path) -> bool {
    fs::read(file).is_ok_and(|text| around_line(&text).is_some())
}

/// What is before hideCore's line and after it. The user's own lines need not be
/// UTF-8.
fn around_line(text: &[u8]) -> Option<(&[u8], &[u8])> {
    let mark = MARK.as_bytes();
    let at = text.windows(mark.len()).position(|part| part == mark)?;
    let start = text[..at].iter().rposition(|byte| *byte == b'\n');
    let end = text[at..].iter().position(|byte| *byte == b'\n');
    Some((
        &text[..start.map_or(0, |start| start + 1)],
        &text[end.map_or(text.len(), |end| at + end + 1)..],
    ))
}

/// Whether each of `commands` is in a folder of `path`.
fn are_on(path: &OsStr, commands: &[&str]) -> bool {
    let folders: Vec<_> = std::env::split_paths(path).collect();
    commands
        .iter()
        .all(|command| folders.iter().any(|one| one.join(command).is_file()))
}

/// Whether a new terminal finds all of `commands` by itself. The app, opened from the
/// desktop, does not know the terminal's `PATH`, so the user's shell says it.
fn finds(shell: &Path, path: &OsStr, commands: &[&str]) -> bool {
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
        .env("PATH", path)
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
            "fish" => {
                let folder = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
                let folder = folder.filter(|folder| folder.is_absolute());
                let folder = folder.unwrap_or_else(|| home.join(".config"));
                (folder.join("fish/conf.d/hidecore.fish"), true)
            }
            _ => return None,
        };
        Some(Self { file, fish })
    }

    /// Returns what it takes to have the file again as it was.
    fn add(&self, bin: &Path, home: &Path) -> io::Result<Done> {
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
        let folder = self.file.parent().expect("the file is in a folder");
        let missing = folder.ancestors().take_while(|folder| !folder.exists());
        let folders = missing.map(Path::to_owned).collect();
        fs::create_dir_all(folder)?;
        let before = match fs::read(&self.file) {
            Ok(before) => Some(before),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.file)?;
        let last = before.as_deref().and_then(<[u8]>::last);
        let unended = last.is_some_and(|last| *last != b'\n');
        file.write_all(format!("{}{line}", if unended { "\n" } else { "" }).as_bytes())?;
        Ok(Done {
            for_kubectl: false,
            file: Some(self.file.clone()),
            made: before.is_none(),
            unended,
            folders,
        })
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

    fn offer(shell: &Path, data: &Path, home: &Path, command: &str) -> Found {
        let path = OsStr::new("/nowhere");
        offer_to(Some(shell), path, data, home, &[command]).unwrap()
    }

    #[test]
    fn the_file_is_again_as_it_was() {
        let root = tempfile::tempdir().unwrap();
        let (home, data) = (root.path().join("home"), root.path().join("home/.hidecore"));
        fs::create_dir_all(&home).unwrap();
        let bash = shell(root.path(), "bash");
        let startup = Startup::of(&bash, &home).unwrap().file;
        let as_they_were: [&[u8]; 5] = [
            b"",
            b"\n",
            b"umask 022\n",
            b"umask 022",
            // Latin-1, and the ends of lines as Windows has them.
            b"# caf\xe9\r\nalias a=b\r\n",
        ];
        for before in as_they_were {
            fs::write(&startup, before).unwrap();
            assert_eq!(
                offer(&bash, &data, &home, "docker"),
                Found::Ours { new: true }
            );
            withdraw(&data).unwrap();
            assert_eq!(fs::read(&startup).unwrap(), before);
        }
        // What the user wrote after the line stays, and begins a line.
        fs::write(&startup, "one").unwrap();
        offer(&bash, &data, &home, "docker");
        let mut file = fs::OpenOptions::new().append(true).open(&startup).unwrap();
        file.write_all(b"two").unwrap();
        withdraw(&data).unwrap();
        assert_eq!(fs::read_to_string(&startup).unwrap(), "one\ntwo");
    }

    #[test]
    fn a_terminal_from_before_does_not_count() {
        let ours = Path::new("/home/ana/.hidecore/bin");
        let path = OsStr::new("/usr/bin:/home/ana/.hidecore/bin:/bin");
        assert_eq!(without(Some(path), ours), "/usr/bin:/bin");
        assert_eq!(without(None, ours), "");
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

        let offer = || offer(&bash, &data, &home, "docker");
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
        assert_eq!(fs::read_to_string(&own).unwrap(), "alias ll='ls -l'");
        assert!(startup.is_symlink());
        // Back again; then the user takes it out, and it stays out.
        assert_eq!(offer(), Found::Ours { new: true });
        fs::write(&own, "").unwrap();
        assert_eq!(offer(), Found::No);
        withdraw(&data).unwrap();
        assert_eq!(offer(), Found::No);
        assert!(!is_on(&data));
        // Until they ask for it. One that is there is not written twice.
        for new in [true, false] {
            forget_a_lost_line(&data).unwrap();
            assert_eq!(offer(), Found::Ours { new });
        }
    }

    #[test]
    fn nothing_is_written_where_nothing_is_missing_or_known() {
        let root = tempfile::tempdir().unwrap();
        let (home, data) = (root.path().join("home"), root.path().join("home/.hidecore"));
        fs::create_dir_all(&home).unwrap();
        let bash = shell(root.path(), "bash");
        assert_eq!(offer(&bash, &data, &home, "cd"), Found::Already);
        let other = shell(root.path(), "nu");
        assert_eq!(offer(&other, &data, &home, "docker"), Found::No);
        // It is asked nothing: what is on the `PATH` here counts.
        let path = root.path().as_os_str();
        let found = offer_to(Some(&other), path, &data, &home, &["bash"]).unwrap();
        assert_eq!(found, Found::Already);
        assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
        // A file that hideCore made goes with the line, and so do its folders.
        fs::create_dir(home.join(".config")).unwrap();
        let fish = shell(root.path(), "fish");
        let found = offer(&fish, &data, &home, "docker");
        assert_eq!(found, Found::Ours { new: true });
        withdraw(&data).unwrap();
        assert_eq!(fs::read_dir(home.join(".config")).unwrap().count(), 0);
    }
}
