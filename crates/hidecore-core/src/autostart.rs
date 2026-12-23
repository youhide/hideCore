//! What opens the app when the user logs in, for its item in the tray (ADR 0035): a file in
//! the autostart folder of a Linux desktop, and on Windows a value in the user's registry.
//!
//! It is the user's as soon as they change it, and then nothing here touches it. One that
//! they deleted does not come back, until they turn the start at login off and on again: a
//! note tells it from one that was never there.

// Tested everywhere.
#[cfg_attr(windows, allow(dead_code))]
mod desktop;
#[cfg(windows)]
mod windows;

use std::fs;
use std::io;
use std::path::Path;

#[cfg(not(windows))]
pub use desktop::Autostart;
#[cfg(windows)]
pub use windows::Autostart;

/// Tells the app that nobody opened it.
pub const AT_LOGIN: &str = "--at-login";
/// Has the app have another one quit, and open no window itself.
pub const LEAVE: &str = "--leave";

/// `None` where there is no such file.
fn read(file: &Path) -> io::Result<Option<String>> {
    match fs::read(file) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn remove(file: &Path) -> io::Result<()> {
    match fs::remove_file(file) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}
