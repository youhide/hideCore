//! Has the windows of Linux programs, for a Mac to show (ADR 0040, 5).
//!
//! The agent starts it with the first program that connects, and gives it sockets over its standard input
//! ([`hidecore_desktop::handover`]). It speaks Wayland with the programs, and with the Mac's
//! program what `hidecore-desktop` describes. It ends by itself some time after the last program.

#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
mod app;
#[cfg(target_os = "linux")]
mod clipboard;
#[cfg(target_os = "linux")]
mod confine;
#[cfg(target_os = "linux")]
mod keys;
#[cfg(target_os = "linux")]
mod limits;
#[cfg(target_os = "linux")]
mod line;
#[cfg(target_os = "linux")]
mod link;
#[cfg(target_os = "linux")]
mod menu;
#[cfg(target_os = "linux")]
mod rect;
#[cfg(target_os = "linux")]
mod serve;
#[cfg(target_os = "linux")]
mod shm;
#[cfg(target_os = "linux")]
mod surface;
#[cfg(target_os = "linux")]
mod window;
#[cfg(target_os = "linux")]
mod xkb;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    match serve::serve(std::env::args().skip(1)) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("hidecore-compositor: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("hidecore-compositor: it runs in hideCore's guest");
    std::process::ExitCode::FAILURE
}
