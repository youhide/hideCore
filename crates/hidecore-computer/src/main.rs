//! `hidecore-computer`: one of hideCore's whole computers (ADR 0042), its virtual machine and
//! its window. The daemon starts one for each and tells it what to do
//! ([`hidecore_core::computer`]). It outlives the daemon, which finds it again.

#[cfg(unix)]
mod install;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(unix)]
mod run;

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    run::main()
}

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    let mut words = std::env::args_os().skip(1);
    if words.next().is_some_and(|word| word == linux::WITH_US) {
        let error = linux::become_another(words);
        eprintln!("hidecore-computer: {error}");
        return std::process::ExitCode::FAILURE;
    }
    run::main()
}

#[cfg(windows)]
fn main() {
    eprintln!("hidecore-computer: not on Windows");
    std::process::exit(1);
}
