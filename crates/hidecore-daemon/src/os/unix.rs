//! macOS and Linux.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use hidecore_core::config::Config;
use hidecore_core::machine::{self, Share, Terminal};
use hidecore_core::paths::Paths;
use hidecore_platform::ipc::BlockingStream;
use hidecore_session::own;
use socket2::Socket;
use tokio::signal::unix::{SignalKind, signal};

use super::Folder;

#[path = "limits.rs"]
mod limits;

/// Becomes a command that a machine asked for, if the daemon itself started this to.
pub fn begin() -> io::Result<()> {
    own::enter()
}

/// What no machine sees of this computer's folders: hideCore's own, with the disk that has
/// every machine's files. Under both names, where the user keeps it behind a link.
pub fn own_folders(paths: &Paths) -> io::Result<Vec<PathBuf>> {
    Ok(vec![paths.data_dir.clone(), paths.data_dir.canonicalize()?])
}

/// What may be taken of this computer's disk, where the engine cannot see how full that is: in
/// the VM its own is a file here, and may have room that is not there.
pub fn room(disk: &Path) -> Option<u64> {
    if cfg!(target_os = "linux") {
        return None;
    }
    let on = rustix::fs::statvfs(disk);
    let on = on.inspect_err(|error| log!("{}: {error}", disk.display()));
    let on = on.ok()?;
    let bytes = |blocks: u64| blocks * on.f_frsize;
    Some(machine::room(bytes(on.f_bavail), bytes(on.f_blocks)))
}

/// This computer's folders as the engine has them: at the same paths.
pub struct Folders;

impl Folders {
    pub fn new(_: &Config, _: &Paths) -> Self {
        Self
    }

    pub fn there(&self, path: &str) -> String {
        path.to_owned()
    }

    pub fn by_its_share(&self, _: &str) -> Option<String> {
        None
    }

    pub fn every(&self, folders: &[PathBuf]) -> Vec<String> {
        let folders = folders.iter();
        folders
            .map(|folder| folder.to_string_lossy().into_owned())
            .collect()
    }
}

pub fn path_here(path: &str) -> String {
    path.to_owned()
}

/// What this process may use.
pub fn prepare() {
    if let Err(error) = limits::raise() {
        log!("the limit on open files: {error}");
    }
}

/// Waits until the system or the user wants the daemon to end.
pub async fn told_to_end() -> io::Result<()> {
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    tokio::select! {
        _ = term.recv() => {}
        _ = interrupt.recv() => {}
    }
    Ok(())
}

/// Under launchd there is no terminal: the log goes to a file, which
/// `hidecore logs` shows.
pub fn log_to_file(path: &Path) -> io::Result<()> {
    if rustix::termios::isatty(std::io::stderr()) {
        return Ok(());
    }
    fs::create_dir_all(path.parent().expect("the logs' folder"))?;
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    rustix::stdio::dup2_stderr(&file)?;
    Ok(())
}

/// The system's own, to which a web address is only one word.
pub fn browser() -> Vec<OsString> {
    let program = if cfg!(target_os = "macos") {
        "/usr/bin/open"
    } else {
        "/usr/bin/xdg-open"
    };
    vec![program.into()]
}

/// Readies a socket that is to have a port. Connections that ended a moment ago are not
/// in the way.
pub fn claim(socket: &Socket) -> io::Result<()> {
    socket.set_reuse_address(true)
}

/// Whether a program has a UDP port, where the system says so to who asks. Here it is taken for a moment
/// to see.
pub fn has_udp(_: u16) -> Option<bool> {
    None
}

/// A command that runs.
pub struct Running {
    program: hidecore_session::Program,
    leader: own::Leader,
}

impl Running {
    /// Carries it to its end over `client`, and ends it if that one leaves. Blocking.
    pub fn carry(self, client: BlockingStream) -> io::Result<()> {
        let Self { program, leader } = self;
        program.carry(client, |times| leader.end(times))
    }
}

/// Starts a command as this process's user, which is never root, through the
/// user's shell, for the PATH a login has.
pub fn run(
    ours: Command,
    command: Vec<String>,
    folder: &Folder,
    terminal: Option<&Terminal>,
) -> io::Result<Running> {
    if rustix::process::geteuid().is_root() {
        return Err(io::Error::other(
            "hideCore runs as root, and no command does",
        ));
    }
    let shell = std::env::var_os("SHELL").map(PathBuf::from);
    let shell = shell.filter(|shell| shell.is_absolute() && shell.is_file());
    let shell = shell.unwrap_or_else(|| "/bin/sh".into());
    let (shell, args) = through(&shell, command);
    let folder = folder_here(folder.there, folder.shares, folder.hidden);
    let (program, leader) = own::start(ours, &shell, args, &folder, terminal)?;
    Ok(Running { program, leader })
}

/// How a login shell is had to run `command`, each of its words as it is.
fn through(shell: &Path, command: Vec<String>) -> (PathBuf, Vec<String>) {
    let name = shell.file_name().unwrap_or_default().to_string_lossy();
    let mut args = vec!["-l".to_owned()];
    if command.is_empty() {
        return (shell.to_owned(), args);
    }
    let (shell, name) = match &*name {
        "sh" | "bash" | "zsh" | "ksh" | "dash" | "fish" => (shell.to_owned(), name.into_owned()),
        // One whose language is not known.
        _ => ("/bin/sh".into(), "sh".to_owned()),
    };
    args.push("-c".to_owned());
    if name == "fish" {
        args.push("exec $argv".to_owned());
    } else {
        args.extend(["exec \"$@\"".to_owned(), name]);
    }
    args.extend(command);
    (shell, args)
}

/// The folder here for a command from a folder there: the same, if the machine
/// has it from here. `/etc` there is another than here.
fn folder_here(folder: Option<&str>, shares: &[Share], hidden: &[String]) -> PathBuf {
    let is_plain = |path: &Path| {
        path.is_absolute()
            && path
                .components()
                .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
    };
    folder
        .map(Path::new)
        .filter(|path| is_plain(path))
        .filter(|path| shares.iter().any(|share| path.starts_with(&share.path)))
        .filter(|path| !hidden.iter().any(|hidden| path.starts_with(hidden)))
        .filter(|path| path.is_dir())
        .map(Path::to_owned)
        .or_else(std::env::home_dir)
        .unwrap_or_else(|| "/".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_folder_only_where_it_is_the_same() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().to_str().unwrap();
        std::fs::create_dir_all(folder.path().join("home/.hidecore/x")).unwrap();
        std::fs::create_dir_all(folder.path().join("home/Git")).unwrap();
        let shares = [Share {
            path: format!("{path}/home"),
            read_only: false,
        }];
        let hidden = [format!("{path}/home/.hidecore")];
        let here = |folder: &str| folder_here(Some(folder), &shares, &hidden);
        let git = format!("{path}/home/Git");
        assert_eq!(here(&git), Path::new(&git));
        let home = std::env::home_dir().unwrap();
        for other in [
            "/etc",
            "Git",
            &format!("{path}/home/none"),
            &format!("{path}/home/Git/../../home"),
            &format!("{path}/homes"),
            &format!("{path}/home/.hidecore/x"),
        ] {
            assert_eq!(here(other), home, "{other}");
        }
        assert_eq!(folder_here(None, &shares, &hidden), home);
    }

    #[test]
    fn the_words_of_a_command_stay_as_they_are() {
        let folder = tempfile::tempdir().unwrap();
        let hostile = ["a b", "$(id)", "`id`", "'\"\\", "-c", "", ";id", "*"];
        let mut command = vec!["printf".to_owned(), "%s\n".to_owned()];
        command.extend(hostile.map(str::to_owned));
        for shell in ["/bin/sh", "/bin/bash", "/usr/bin/zsh", "/usr/bin/fish"] {
            if !Path::new(shell).exists() {
                continue;
            }
            let (shell, args) = through(Path::new(shell), command.clone());
            let output = Command::new(&shell)
                .args(args)
                .env("HOME", folder.path())
                .output()
                .unwrap();
            let said = String::from_utf8(output.stdout).unwrap();
            assert_eq!(said, hostile.map(|word| format!("{word}\n")).concat());
        }
        let csh = through(Path::new("/bin/tcsh"), command);
        assert_eq!(csh.0, Path::new("/bin/sh"));
        let shell = through(Path::new("/bin/tcsh"), Vec::new());
        assert_eq!(shell, ("/bin/tcsh".into(), vec!["-l".to_owned()]));
    }
}
