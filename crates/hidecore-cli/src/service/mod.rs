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

pub use system::{
    COMPUTER, HOST, TOOLS, app, editor, is_on, is_ours, remove_data, start, stop, tidy,
};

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
