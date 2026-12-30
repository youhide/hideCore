//! The network of a whole computer: passt, which hideCore brings under the name `pasta` for its
//! containers (ADR 0028). It is the same program, and goes by what it is called.
//!
//! QEMU could do it by itself, but then the system inside reaches what listens only on this
//! computer's 127.0.0.1, under 10.0.2.2. On a Mac it does not, and here it must not either:
//! what listens there relies on that nobody else gets to it.

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use rustix::io::{FdFlags, fcntl_setfd};

/// The server for names that the system inside is told of. passt asks this computer's in its
/// place, which may listen on 127.0.0.53.
const NAMES: &str = "169.254.1.53";

/// Has passt carry what comes from `end` to this computer's network. It ends when the other end
/// is closed.
pub fn start(end: OwnedFd, log: &Path) -> io::Result<()> {
    fcntl_setfd(&end, FdFlags::empty())?;
    let mut command = Command::new(program());
    command
        .arg0("passt")
        .args(arguments(end.as_raw_fd()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(File::create(log)?);
    let mut child = command
        .spawn()
        .map_err(|error| io::Error::other(format!("its network cannot start: passt: {error}")))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

fn arguments(end: i32) -> Vec<String> {
    let words = [
        "--foreground",
        "--quiet",
        // The gateway is not this computer's 127.0.0.1, and nothing else is.
        "--no-map-gw",
        "--map-host-loopback",
        "none",
        // Nobody gets in from outside, as on a Mac.
        "--tcp-ports",
        "none",
        "--udp-ports",
        "none",
        "--dns",
        NAMES,
        "--dns-forward",
        NAMES,
        "--fd",
    ];
    let end = end.to_string();
    words.map(str::to_owned).into_iter().chain([end]).collect()
}

/// hideCore's own, in the folder beside this program's, or the computer's.
fn program() -> PathBuf {
    let ours = std::env::current_exe().ok();
    let ours = ours.and_then(|exe| Some(exe.parent()?.parent()?.join("guest/pasta")));
    ours.filter(|file| file.is_file())
        .unwrap_or_else(|| "passt".into())
}
