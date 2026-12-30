//! `hidecored` as a program of the user's (ADR 0033). Nobody keeps it running: the app
//! starts it when it opens, which it also does at login, and so does `hidecore start`.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use hidecore_client::control::Client;
use hidecore_core::autostart::Autostart;
use hidecore_core::disk::STAYS;
use hidecore_core::paths::{Paths, app_pipe};
use hidecore_core::protocol::{ClientMessage, ServerMessage};
use hidecore_core::wsl::DISTRIBUTION;
use hidecore_platform::ipc::BlockingStream;
use hidecore_platform::log;
use hidecore_platform::windows::start_apart;
use hidecore_wsl::{Deletion, Wsl};
use serde::de::IgnoredAny;

use super::quit_daemon;

/// What this kind of computer is called.
pub const COMPUTER: &str = "computer";
/// What the engine runs in.
pub const HOST: &str = "engine";
/// Where the app has Docker's tools.
pub const TOOLS: &str = "docker";

/// How long a daemon may take to answer, and a program to be gone once it was told to end.
const PATIENCE: Duration = Duration::from_secs(30);
const LOOK: Duration = Duration::from_millis(50);

/// The folder hideCore is in: its programs in `bin`, the guest in `guest`.
pub fn app() -> io::Result<PathBuf> {
    app_of(&std::env::current_exe()?).ok_or_else(|| {
        io::Error::other(
            "not in hideCore's folder: run the installed hidecore, or run hidecored yourself",
        )
    })
}

/// What Cargo builds is in no folder called `bin`.
fn app_of(exe: &Path) -> Option<PathBuf> {
    let app = exe.parent()?.parent()?;
    app.join("bin/hidecored.exe")
        .is_file()
        .then(|| app.to_path_buf())
}

/// Starts this app's daemon, in the place of one of another version, and waits until it
/// answers.
pub fn start(paths: &Paths, app: &Path) -> io::Result<()> {
    if Client::is_current(&paths.control_socket) {
        return Ok(());
    }
    quit_daemon(paths)?;
    let log = paths.daemon_log();
    fs::create_dir_all(log.parent().expect("the logs' folder"))?;
    // It has a log of its own only once it has begun.
    let said = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)?;
    let begin = said.metadata()?.len();
    let daemon = start_apart(
        &app.join("bin").join("hidecored.exe"),
        &[],
        // The app's own folder could not be removed while somebody is in it.
        paths.data_dir.parent().expect("the home folder"),
        Some(said),
    )?;
    let deadline = Instant::now() + PATIENCE;
    while Client::connect(&paths.control_socket)?.is_none() {
        if let Some(code) = daemon.try_wait()? {
            // Another may have been faster, and this one left the pipe to it.
            if Client::is_current(&paths.control_socket) {
                return Ok(());
            }
            let why =
                last_line(&log, begin).unwrap_or_else(|| format!("it ended with exit code {code}"));
            return Err(io::Error::other(why));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the daemon did not answer: see `hidecore logs`",
            ));
        }
        std::thread::sleep(LOOK);
    }
    Ok(())
}

/// The last thing the daemon wrote down after `begin`, without its name.
fn last_line(log: &Path, begin: u64) -> Option<String> {
    let mut file = fs::File::open(log).ok()?;
    // It was emptied meanwhile if it is shorter.
    let begin = Some(begin).filter(|&begin| begin <= file.metadata().map_or(0, |m| m.len()));
    file.seek(SeekFrom::Start(begin.unwrap_or(0))).ok()?;
    let mut said = Vec::new();
    file.read_to_end(&mut said).ok()?;
    let said = String::from_utf8_lossy(&said);
    let last = said.lines().rfind(|line| !line.trim().is_empty())?;
    Some(log::without_head(last, "hidecored").to_owned())
}

/// Stops the daemon. `false` where none runs.
pub fn stop(paths: &Paths) -> io::Result<bool> {
    // First, for it may refuse.
    let stopped = quit_daemon(paths)?;
    // The app would come at login, and start what was stopped.
    Autostart::current(paths).take()?;
    wait_until_free("hidecored.exe")?;
    Ok(stopped)
}

/// What `hidecore stop --for-update` ends with where neither the daemon nor the app ran.
pub const NOTHING_RAN: i32 = 3;

/// Stops the daemon and the app, whose programs are about to be replaced. They still come
/// at the next login. `false` where neither ran.
pub fn stop_for_update(paths: &Paths) -> io::Result<bool> {
    if is_giving_back(paths) {
        // Before the app is gone.
        return Err(io::Error::other(STAYS));
    }
    // Before the engine: it would show one that failed.
    let app = close_app(paths);
    let daemon = quit_daemon(paths)?;
    for program in ["hidecore-ui.exe", "hidecored.exe"] {
        wait_until_free(program)?;
    }
    Ok(app || daemon)
}

/// Whether the disk gives space back, so that the daemon does not end.
fn is_giving_back(paths: &Paths) -> bool {
    let ask = || {
        Client::connect(&paths.control_socket)
            .ok()??
            .ask(&ClientMessage::Status)
            .ok()
    };
    matches!(ask(), Some(ServerMessage::Status(status)) if status.compacting)
}

/// For who removes hideCore: its programs are in use until the disk is done, and the daemon does
/// not end before.
pub fn wait_for_the_disk(paths: &Paths) {
    while is_giving_back(paths) {
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Has the app quit, which may be in the tray, with its program about to go. It does so for
/// one of another version that opens (`instance.rs` there), and this is none.
/// `false` where no app runs.
pub fn close_app(paths: &Paths) -> bool {
    let ask = || -> io::Result<()> {
        let mut app = BlockingStream::connect(app_pipe(&paths.control_socket))?;
        app.set_read_timeout(Some(PATIENCE))?;
        app.write_all(b"none")?;
        app.shutdown(Shutdown::Write)?;
        app.read_to_end(&mut Vec::new()).map(drop)
    };
    let was_there = ask().is_ok();
    if was_there {
        let _ = wait_until_free("hidecore-ui.exe");
    }
    was_there
}

/// Waits for the end of a program beside this one, which has said that it goes: until then
/// Windows lets nobody replace or remove it.
fn wait_until_free(program: &str) -> io::Result<()> {
    let program = std::env::current_exe()?.with_file_name(program);
    let deadline = Instant::now() + PATIENCE;
    while is_running(&program) {
        if Instant::now() >= deadline {
            return Err(io::Error::other(format!(
                "{} is still running",
                program.display()
            )));
        }
        std::thread::sleep(LOOK);
    }
    Ok(())
}

/// Windows lets nobody write to a program that runs.
fn is_running(program: &Path) -> bool {
    const SHARING_VIOLATION: i32 = 32;
    match fs::OpenOptions::new().write(true).open(program) {
        Err(error) => {
            error.kind() == io::ErrorKind::ExecutableFileBusy
                || error.raw_os_error() == Some(SHARING_VIOLATION)
        }
        Ok(_) => false,
    }
}

/// What `hidecore delete` deletes: hideCore's own WSL distribution, and the data folder.
pub struct Data {
    distribution: Deletion,
    disk: PathBuf,
    folder: PathBuf,
}

impl Data {
    /// Fails if WSL has another's distribution by that name.
    pub fn of(paths: &Paths) -> io::Result<Self> {
        let disk = paths.wsl_dir();
        Ok(Self {
            distribution: Deletion::of(Wsl::of_this_computer(), disk.clone())?,
            disk,
            folder: paths.data_dir.clone(),
        })
    }

    /// Where it is, for who is asked.
    pub fn place(&self) -> String {
        format!(
            "the WSL distribution {DISTRIBUTION} ({}) and {}",
            self.disk.display(),
            self.folder.display()
        )
    }

    /// What may stay after it, and where to look for that.
    pub fn may_stay(&self) -> Option<String> {
        self.distribution.may_stay()
    }

    pub fn remove(&self) -> io::Result<()> {
        self.distribution.run()?;
        // hideCore's folder around the disk, which nothing else is in.
        if let Some(around) = self.disk.parent() {
            let _ = fs::remove_dir(around);
        }
        match fs::remove_dir_all(&self.folder) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

/// The installer removes what it has put there.
pub fn tidy(_: &Paths) -> io::Result<()> {
    Ok(())
}

/// A user has one: the installer knows where it is.
pub fn is_ours(_: &Path) -> bool {
    true
}

/// Whether a daemon that does not answer is to run: nobody starts it but who asks.
pub fn is_due(_: &Paths) -> bool {
    false
}

/// The copy of the disk that hideCore did not delete by itself, for the user to know of.
pub fn copy_of_the_disk(paths: &Paths) -> Option<String> {
    match hidecore_wsl::noted::<IgnoredAny>(&paths.wsl_dir()) {
        Ok(copied) => copied
            .filter(|copied| copied.file.exists())
            .map(|copied| copied.stays()),
        Err(error) => Some(error.to_string()),
    }
}

/// Opens a file in the user's editor and waits.
pub fn editor() -> Command {
    Command::new("notepad.exe")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_whole_one_is_an_app() {
        let root = tempfile::tempdir().unwrap();
        for folder in ["debug", "bin"] {
            fs::create_dir(root.path().join(folder)).unwrap();
        }
        let exe = |folder: &str| root.path().join(folder).join("hidecore.exe");
        fs::write(root.path().join("debug/hidecored.exe"), "").unwrap();
        assert_eq!(app_of(&exe("debug")), None);
        fs::write(root.path().join("bin/hidecored.exe"), "").unwrap();
        assert_eq!(app_of(&exe("bin")).as_deref(), Some(root.path()));
    }

    #[test]
    fn a_program_that_runs_is_seen() {
        assert!(is_running(&std::env::current_exe().unwrap()));
        let gone = tempfile::tempdir().unwrap().path().join("gone.exe");
        assert!(!is_running(&gone));
    }

    #[test]
    fn the_daemon_s_last_word_is_why_it_ended() {
        let folder = tempfile::tempdir().unwrap();
        let log = folder.path().join("log");
        let before = "hidecored: from another day\n";
        fs::write(&log, before).unwrap();
        let begin = before.len() as u64;
        assert_eq!(last_line(&log, begin), None);
        fs::write(
            &log,
            format!(
                "{before}hidecored: one\n2026-12-30 14:03:07.042-03:00 hidecored: no guest\n\n"
            ),
        )
        .unwrap();
        assert_eq!(last_line(&log, begin).as_deref(), Some("no guest"));
        assert_eq!(last_line(&log, 5000).as_deref(), Some("no guest"));
    }
}
