//! `hidecore-guest`: the agent inside hideCore's guest (ADR 0011).
//!
//! Started by the kernel as PID 1 from the read-only base image, it lays a
//! writable root over it and runs again as `hidecore-guest agent`: the
//! guest's init, and the daemon's hands there. The same binary is the
//! launcher and the init of the environments (`environment NAME`,
//! `environment-init NAME`). Run by hand as any other PID (for a test), it
//! skips the init duties and only listens.

#[cfg(target_os = "linux")]
macro_rules! log {
    ($($arg:tt)*) => { eprintln!("hidecore-guest: {}", format_args!($($arg)*)) };
}

#[cfg(target_os = "linux")]
mod agent;
#[cfg(target_os = "linux")]
mod environment;
#[cfg(target_os = "linux")]
mod init;
#[cfg(target_os = "linux")]
mod network;
#[cfg(target_os = "linux")]
mod reaper;
#[cfg(target_os = "linux")]
mod sys;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("agent") => agent::main(),
        Some("environment") => environment::launch(&args[1..]),
        Some("environment-init") => environment::init(&args[1..]),
        _ if rustix::process::getpid().is_init() => {
            let error = init::overlay_root();
            // Without a writable root the agent still answers, so the host
            // can see what went wrong.
            log!("no writable root: {error}");
            agent::main()
        }
        _ => agent::main(),
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("hidecore-guest runs inside hideCore's Linux guest");
    std::process::ExitCode::FAILURE
}
