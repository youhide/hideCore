//! `hidecore-guest`: the agent inside hideCore's guest (ADR 0011).
//!
//! Started by the kernel as PID 1 from the read-only base image, it lays a
//! writable root over it and runs again as `hidecore-guest agent`: the
//! guest's init, and the daemon's hands there. The same binary is the
//! launcher and the init of the environments (`environment NAME`,
//! `environment-init NAME`), of the machines (`machine-…`) and of k3s (`kubernetes`), as
//! `hidecore-runtime` what dockerd runs containers with, and as `mac` and
//! `xdg-open` a program in a machine. As `hidecore-launch` it starts the box in
//! WSL, from outside of it, and as `mount` that program for WSL there. Run by hand as any other PID (for a test), it skips
//! the init duties and only listens.

/// Logs to the console with the time since boot, as the kernel does, and the time of day in UTC,
/// as dockerd does, whose lines are beside these. Each line is one write, so the lines of the
/// agent's processes never mix.
#[cfg(target_os = "linux")]
macro_rules! log {
    ($($arg:tt)*) => {{
        let (since, time) = (crate::since_boot(), crate::time_of_day());
        let line = format!("hidecore-guest [{since} {time}]: {}\n", format_args!($($arg)*));
        let _ = std::io::Write::write_all(&mut std::io::stderr(), line.as_bytes());
    }};
}

/// Seconds since the kernel started, to the millisecond.
#[cfg(target_os = "linux")]
fn since_boot() -> String {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    format!("{}.{:03}", now.tv_sec, now.tv_nsec / 1_000_000)
}

/// Now in UTC, as in `06:26:05.398Z`.
#[cfg(target_os = "linux")]
fn time_of_day() -> String {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let since = since.unwrap_or_default();
    let (minutes, seconds) = (since.as_secs() / 60, since.as_secs() % 60);
    let (hour, minute) = (minutes / 60 % 24, minutes % 60);
    let thousandths = since.subsec_millis();
    format!("{hour:02}:{minute:02}:{seconds:02}.{thousandths:03}Z")
}

#[cfg(target_os = "linux")]
mod agent;
#[cfg(target_os = "linux")]
mod binfmt;
#[cfg(target_os = "linux")]
mod boxed;
#[cfg(target_os = "linux")]
mod builder;
#[cfg(target_os = "linux")]
mod costs;
#[cfg(target_os = "linux")]
mod door;
#[cfg(target_os = "linux")]
mod environment;
#[cfg(target_os = "linux")]
mod events;
#[cfg(target_os = "linux")]
mod hold;
#[cfg(target_os = "linux")]
mod hybrid;
#[cfg(target_os = "linux")]
mod init;
#[cfg(target_os = "linux")]
mod kubernetes;
#[cfg(target_os = "linux")]
mod limits;
#[cfg(target_os = "linux")]
mod machine;
#[cfg(target_os = "linux")]
mod mount;
#[cfg(target_os = "linux")]
mod network;
#[cfg(target_os = "linux")]
mod ports;
#[cfg(target_os = "linux")]
mod reaper;
#[cfg(target_os = "linux")]
mod replaced;
#[cfg(target_os = "linux")]
mod trust;
#[cfg(target_os = "linux")]
mod usb;
#[cfg(target_os = "linux")]
mod windows;
#[cfg(target_os = "linux")]
mod wsl;
#[cfg(target_os = "linux")]
mod x11;

#[cfg(target_os = "linux")]
use hidecore_guest::{seal, sys};

#[cfg(target_os = "linux")]
use machine::launch;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    let mut args = std::env::args();
    let name = args.next().unwrap_or_default();
    let args: Vec<String> = args.collect();
    if std::path::Path::new(&name).file_name() == Some(hybrid::RUNTIME.as_ref()) {
        return hybrid::runtime(&args);
    }
    if std::path::Path::new(&name).file_name() == Some(mount::NAME.as_ref()) {
        return mount::run();
    }
    if std::path::Path::new(&name).file_name() == Some(wsl::NAME.as_ref()) {
        limits::of_programs();
        return wsl::run(&args);
    }
    let tool = std::path::Path::new(&name).file_name();
    if let Some(code) = tool
        .and_then(|tool| tool.to_str())
        .and_then(|tool| machine::tools::run(tool, &args))
    {
        return code;
    }
    if matches!(args.first(), Some(role) if role != "agent") {
        limits::of_programs();
    }
    match args.first().map(String::as_str) {
        Some("agent") => agent::main(),
        Some("box") => boxed::run(boxed::launch, &args[1..]),
        Some("box-check") => boxed::check(&args[1..]),
        Some("box-checking") => boxed::checking(&args[1..]),
        Some("box-clear") => boxed::clear(&args[1..]),
        Some("box-clearing") => boxed::clearing(&args[1..]),
        Some("box-delete") => boxed::delete(&args[1..]),
        Some("box-deleting") => boxed::deleting(&args[1..]),
        Some("box-inside") => boxed::run(boxed::inside, &args[1..]),
        Some("box-init") => boxed::run(boxed::init, &args[1..]),
        Some("environment") => environment::launch(&args[1..]),
        Some("environment-init") => environment::init(&args[1..]),
        Some("kubernetes") => launch::run("kubernetes", kubernetes::launch::run, &args[1..]),
        Some("kubernetes-clear") => {
            launch::run("kubernetes", kubernetes::launch::clear, &args[1..])
        }
        Some("vsock-ways") => seal::ways(),
        Some("machine-outside") => launch::run("machine", launch::outside, &args[1..]),
        Some("machine-inside") => launch::run("machine", launch::inside, &args[1..]),
        Some("machine-init") => launch::run("machine", launch::init, &args[1..]),
        Some("x11") => launch::run("X server", x11::outside, &args[1..]),
        Some("x11-inside") => launch::run("X server", |_| x11::inside(), &args[1..]),
        Some("machine-enter") => launch::run("machine", launch::enter, &args[1..]),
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
