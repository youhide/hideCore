//! `hidecore-guest`: the agent inside hideCore's guest.
//!
//! It is the guest's init (PID 1): it mounts the kernel's filesystems, reaps
//! orphaned processes and listens for the daemon on vsock port
//! [`AGENT_PORT`](hidecore_core::guest::AGENT_PORT). Run as any other PID
//! (for a test), it skips the init duties and only listens.

#[cfg(target_os = "linux")]
mod agent;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    agent::main()
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("hidecore-guest runs inside hideCore's Linux guest");
    std::process::ExitCode::FAILURE
}
