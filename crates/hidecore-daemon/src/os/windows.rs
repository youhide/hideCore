//! Windows, where the engine is still to come (ADR 0033).

use std::ffi::OsString;
use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::Command;

use hidecore_core::machine::Terminal;
use hidecore_core::paths::Paths;
use hidecore_platform::ipc::BlockingStream;
use hidecore_platform::windows::{hold_alone, write_errors_to};
use socket2::Socket;
use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close, ctrl_logoff, ctrl_shutdown};

use super::Folder;

#[path = "folders.rs"]
mod folders;

pub use folders::{Folders, path_here};

pub fn begin() -> io::Result<()> {
    Ok(())
}

/// What no machine sees of this computer's folders: hideCore's own, and the one with the disk
/// that has every machine's files.
pub fn own_folders(paths: &Paths) -> io::Result<Vec<PathBuf>> {
    let disk = paths.wsl_dir();
    let around = disk.parent().map_or_else(|| disk.clone(), Path::to_owned);
    Ok(vec![paths.data_dir.clone(), around])
}

/// Nothing here is as scarce as elsewhere.
pub fn prepare() {}

/// Waits until the system or the user wants the daemon to end.
pub async fn told_to_end() -> io::Result<()> {
    let mut interrupt = ctrl_c()?;
    let mut stop = ctrl_break()?;
    let mut close = ctrl_close()?;
    let mut logoff = ctrl_logoff()?;
    let mut shutdown = ctrl_shutdown()?;
    tokio::select! {
        _ = interrupt.recv() => {}
        _ = stop.recv() => {}
        _ = close.recv() => {}
        _ = logoff.recv() => {}
        _ = shutdown.recv() => {}
    }
    Ok(())
}

/// Started at login there is no console: the log goes to a file, which `hidecore logs`
/// shows.
pub fn log_to_file(path: &Path) -> io::Result<()> {
    if io::stderr().is_terminal() {
        return Ok(());
    }
    fs::create_dir_all(path.parent().expect("the logs' folder"))?;
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    write_errors_to(file)
}

/// The system's own way to open an address, which takes the rest of its line for one: what
/// is in an address has no meaning to it.
pub fn browser() -> Vec<OsString> {
    let system = std::env::var_os("SystemRoot").map_or_else(|| r"C:\Windows".into(), PathBuf::from);
    vec![
        system.join(r"System32\rundll32.exe").into(),
        "url.dll,FileProtocolHandler".into(),
    ]
}

/// Readies a socket that is to have a port. Without this another program could take the
/// port too, and get the connections. What `claim` asks for elsewhere would here let it.
pub fn claim(socket: &Socket) -> io::Result<()> {
    hold_alone(socket)
}

/// No command runs here yet.
pub enum Running {}

impl Running {
    pub fn carry(self, _: BlockingStream) -> io::Result<()> {
        match self {}
    }
}

pub fn run(_: Command, _: Vec<String>, _: &Folder, _: Option<&Terminal>) -> io::Result<Running> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "hideCore does not run commands for machines on Windows yet",
    ))
}
