//! Windows (ADR 0033).

use std::ffi::OsString;
use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};

use hidecore_core::machine;
use hidecore_core::paths::Paths;
pub use hidecore_core::shared::{Folders, path_here};
use hidecore_platform::windows::{self, hold_alone, space, write_errors_to};
use hidecore_session::own;
use socket2::Socket;
use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close, ctrl_logoff, ctrl_shutdown};

#[path = "programs.rs"]
mod programs;

pub use programs::run;

/// Becomes what runs a command in a terminal that a machine asked for, if the daemon itself
/// started this to.
pub fn begin() -> io::Result<()> {
    own::enter()
}

/// What no machine sees of this computer's folders: hideCore's own, and the one with the disk
/// that has every machine's files.
pub fn own_folders(paths: &Paths) -> io::Result<Vec<PathBuf>> {
    let disk = paths.wsl_dir();
    let around = disk.parent().map_or_else(|| disk.clone(), Path::to_owned);
    Ok(vec![paths.data_dir.clone(), around])
}

/// What may be taken of the drive that has the folder of the engine's disk: that one is a file, and
/// says it has room that is not there. What is free inside the file is not counted. Linux may well
/// write where it never did.
pub fn room(disk: &Path) -> Option<u64> {
    let space = space(disk).inspect_err(|error| log!("{}: {error}", disk.display()));
    let (free, whole) = space.ok()?;
    Some(machine::room(free, whole))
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

/// Whether a program has a UDP port. To take it on every address for a moment, as elsewhere, has Windows
/// ask its user about the firewall, and it keeps a rule.
pub fn has_udp(port: u16) -> Option<bool> {
    let has = windows::has_udp(port);
    has.inspect_err(|error| log!("the UDP ports in use: {error}"))
        .ok()
}
