//! `hidecore-computer`: one of hideCore's whole computers (ADR 0042), its virtual machine and
//! its window. The daemon starts one for each and tells it what to do
//! ([`hidecore_core::computer`]). It outlives the daemon, which finds it again.

#[cfg(unix)]
macro_rules! log {
    ($($arg:tt)*) => { hidecore_platform::log::line(format_args!($($arg)*)) };
}

#[cfg(unix)]
mod install;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(unix)]
mod run;

#[cfg(unix)]
const NAME: &str = "hidecore-computer";

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    hidecore_platform::log::begin(NAME);
    run::main()
}

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    hidecore_platform::log::begin(NAME);
    let mut words = std::env::args_os().skip(1);
    let first = words.next();
    let is = |word: &str| first.as_ref().is_some_and(|first| first == word);
    let ended = if is(linux::WITH_US) {
        Err(linux::become_another(words))
    } else if is(linux::WINDOW) {
        linux::show(words)
    } else {
        return run::main();
    };
    match ended {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            log!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn main() {
    eprintln!("hidecore-computer: not on Windows");
    std::process::exit(1);
}
