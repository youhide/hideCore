//! What runs `hidecored`: launchd on macOS (ADR 0013), the user's systemd on
//! Linux (ADR 0028), and nobody on Windows: there it is a program of the user's that the
//! app starts at login (ADR 0033).

use std::io;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use hidecore_client::config;
use hidecore_client::control::Client;
use hidecore_core::paths::Paths;
use hidecore_core::protocol::ClientMessage;

#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod system;

#[cfg(not(target_os = "macos"))]
pub use system::close_app;
pub use system::{COMPUTER, Data, HOST, TOOLS, app, editor, is_due, is_ours, stop, tidy};
#[cfg(windows)]
pub use system::{NOTHING_RAN, copy_of_the_disk, stop_for_update, wait_for_the_disk};
#[cfg(target_os = "linux")]
pub use system::{
    allow_kubernetes, left, set_ids_aside, take_back_from_root, take_back_kubernetes,
};

/// Starts this app's daemon, in the place of one of another version. One that runs goes on
/// where the new one would not start.
pub fn start(paths: &Paths, app: &Path) -> io::Result<()> {
    config::check(paths)?;
    system::start(paths, app)
}

/// An editor that the user named, through the shell, since many are set as `code --wait`.
pub fn in_shell(editor: &str, file: &Path) -> Command {
    #[cfg(unix)]
    {
        let mut command = Command::new("/bin/sh");
        command.arg("-c").arg(format!("{editor} \"$1\""));
        command.arg("sh").arg(file);
        command
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut command = Command::new("cmd.exe");
        // It takes the first and the last quote of the line away, and leaves the rest.
        command.raw_arg(format!("/D /S /C \"{editor} \"{}\"\"", file.display()));
        command
    }
}

/// Waits for an unregistered daemon to exit: it was only
/// signaled, and it powers the engine's host off first.
fn wait_until_gone(paths: &Paths) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(40);
    while Client::connect(&paths.control_socket)?.is_some() {
        if Instant::now() >= deadline {
            return Err(io::Error::other("the daemon is still stopping"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Ends a daemon that is no service. `false` where none runs.
fn quit_daemon(paths: &Paths) -> io::Result<bool> {
    let Some(mut client) = Client::connect(&paths.control_socket)? else {
        return Ok(false);
    };
    client.ask(&ClientMessage::Quit)?;
    wait_until_gone(paths)?;
    Ok(true)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_daemon_that_does_not_run_has_stopped() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(home.path());
        assert!(!quit_daemon(&paths).unwrap());
        // What one leaves that was killed: a socket with nobody behind it.
        std::fs::create_dir_all(&paths.run_dir).unwrap();
        drop(std::os::unix::net::UnixListener::bind(&paths.control_socket).unwrap());
        assert!(!quit_daemon(&paths).unwrap());
        wait_until_gone(&paths).unwrap();
    }
}
