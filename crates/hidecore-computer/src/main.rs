//! `hidecore-computer`: one of hideCore's whole computers (ADR 0042), its virtual machine and
//! its window. The daemon starts one for each and tells it what to do
//! ([`hidecore_core::computer`]). It outlives the daemon, which finds it again.

#[cfg(target_os = "macos")]
mod install;
#[cfg(target_os = "macos")]
mod run;

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    run::main()
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("hidecore-computer: only on a Mac");
    std::process::exit(1);
}
