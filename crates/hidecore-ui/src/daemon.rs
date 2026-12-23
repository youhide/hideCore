//! Starting `hidecored` from the app. The `hidecore` next to it in
//! hideCore.app knows how (ADR 0013), so the app runs that: one way to
//! start, from a window and from a terminal.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use hidecore_client::control::Client;
use hidecore_core::paths::Paths;

/// How far the app's own start has come.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Start {
    #[default]
    NotAsked,
    Going,
    Failed(String),
}

/// The `hidecore` this app came with. `None` for an app by itself, as
/// `cargo run` starts it: whoever runs that runs a daemon too.
pub fn command() -> Option<PathBuf> {
    beside(&std::env::current_exe().ok()?.canonicalize().ok()?)
}

/// What says that the programs are in a whole hideCore: its `hidecore` starts
/// only that.
const WHOLE: &str = if cfg!(target_os = "linux") {
    "guest/hidecore-guest"
} else {
    "Info.plist"
};

fn beside(exe: &Path) -> Option<PathBuf> {
    let programs = exe.parent()?;
    let command = programs.join("hidecore");
    let whole = programs.parent()?.join(WHOLE);
    (whole.is_file() && command.is_file()).then_some(command)
}

/// What a first start may ask on Linux, where a package has not seen to it: the
/// question itself names only a shell.
pub const PASSWORD: &str = "If you are asked for a password, it is to let AppArmor know \
                            hideCore, this once.";

/// Whether that may be asked.
pub fn may_ask() -> bool {
    cfg!(target_os = "linux") && command().is_some_and(|command| !command.starts_with("/usr"))
}

/// Whether opening the app has to start a daemon: none runs, or one of
/// another version, as after an update.
pub fn is_missing() -> bool {
    Paths::current().is_some_and(|paths| !Client::is_current(&paths.control_socket))
}

/// Runs `hidecore start` to its end.
pub fn start(command: &Path) -> io::Result<()> {
    run(command, &["start"])
}

/// Runs `hidecore set-up`, for a daemon that runs already: a start that failed may
/// have left terminals and Docker without it.
pub fn set_up(command: &Path) -> io::Result<()> {
    run(command, &["set-up"])
}

/// Stops the daemon and starts it again, with what `config.toml` holds now.
pub fn restart(command: &Path) -> io::Result<()> {
    run(command, &["stop"])?;
    run(command, &["start"])
}

/// Whether this app can have `/var/run/docker.sock` lead to hideCore: only a release on
/// a Mac has the helper for it (ADR 0034).
pub fn can_take_the_socket() -> bool {
    cfg!(target_os = "macos")
        && command().is_some_and(|command| {
            command.ancestors().nth(2).is_some_and(|contents| {
                contents
                    .join("Library/LaunchDaemons/io.github.youhide.hidecore.helper.plist")
                    .is_file()
            })
        })
}

/// Whether it leads there now.
pub fn has_the_socket() -> bool {
    #[cfg(target_os = "macos")]
    return Paths::current().is_some_and(|paths| hidecore_helper::leads_to(&paths.docker_socket));
    #[cfg(not(target_os = "macos"))]
    false
}

/// Has it lead to hideCore, or as before. The first waits until the user allows it.
pub fn take_the_socket(on: bool) -> io::Result<()> {
    let command = command().ok_or_else(|| io::Error::other("this app is not in hideCore.app"))?;
    run(&command, &["docker-socket", if on { "on" } else { "off" }])
}

/// Whether this computer lets hideCore make machines.
pub fn machines_are_allowed() -> bool {
    cfg!(feature = "testing") || hidecore_client::machines::are_allowed()
}

/// Has this computer allow machines, which asks for the password (ADR 0031).
pub fn allow_machines() -> io::Result<()> {
    let command = command().ok_or_else(|| {
        io::Error::other("this app is not in a whole hideCore: `hidecore machine allow` does it")
    })?;
    run(&command, &["machine", "allow", "--yes"])
}

fn run(command: &Path, args: &[&str]) -> io::Result<()> {
    let output = Command::new(command)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()?;
    if output.status.success() {
        return Ok(());
    }
    Err(io::Error::other(problem(&output.stderr)))
}

/// What a failed `hidecore` said, without its name.
fn problem(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    let text = text.strip_prefix("hidecore: ").unwrap_or(text);
    if text.is_empty() {
        return "It ended without saying why: see `hidecore logs`.".to_owned();
    }
    let mut letters = text.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    first.chain(letters).collect()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn only_a_bundle_has_the_command() {
        let root = tempfile::tempdir().unwrap();
        let programs = root.path().join("hideCore.app/Contents/MacOS");
        fs::create_dir_all(&programs).unwrap();
        fs::write(programs.join("hidecore"), "").unwrap();
        let app = programs.join("hidecore-ui");
        assert_eq!(beside(&app), None);
        let whole = root.path().join("hideCore.app/Contents").join(WHOLE);
        fs::create_dir_all(whole.parent().unwrap()).unwrap();
        fs::write(whole, "").unwrap();
        assert_eq!(beside(&app), Some(programs.join("hidecore")));
    }

    #[test]
    fn a_failure_reads_as_a_sentence() {
        assert_eq!(
            problem(b"hidecore: the daemon is still stopping\n"),
            "The daemon is still stopping"
        );
        assert!(problem(b"").contains("hidecore logs"));
    }
}
