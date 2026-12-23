//! What runs `hidecored`: launchd on macOS (ADR 0013), the user's systemd on
//! Linux (ADR 0028).

use std::io;
use std::time::{Duration, Instant};

use hidecore_client::control::Client;
use hidecore_core::paths::Paths;
use hidecore_core::protocol::ClientMessage;

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod system;
#[cfg(not(target_os = "macos"))]
#[path = "linux.rs"]
mod system;

#[cfg(target_os = "linux")]
pub use system::close_app;
pub use system::{
    COMPUTER, HOST, TOOLS, app, editor, is_due, is_ours, remove_data, start, stop, tidy,
};

#[cfg(not(target_os = "macos"))]
pub use system::set_ids_aside;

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
