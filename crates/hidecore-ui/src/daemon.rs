//! Starting `hidecored` from the app. The `hidecore` next to it in
//! hideCore.app knows how (ADR 0013), so the app runs that: one way to
//! start, from a window and from a terminal.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use hidecore_client::config;
use hidecore_client::control::Client;
use hidecore_core::config::Wrong;
use hidecore_core::model::Status;
use hidecore_core::paths::Paths;
use hidecore_core::protocol::{ClientMessage, ServerMessage};

/// How far the app's own start has come.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Start {
    #[default]
    NotAsked,
    Going,
    Failed(Problem),
}

/// Why it could not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// All of it, for the window.
    pub text: String,
    /// What is wrong in `config.toml`, if that is it.
    pub settings: Option<Wrong>,
}

impl Problem {
    /// Of what a failed `hidecore` said. It read the file first, and so does this: nothing
    /// starts with one that is wrong. Not for the window's thread.
    pub fn of(error: &io::Error) -> Self {
        let checked = Paths::current().and_then(|paths| config::check(&paths).err());
        Self {
            text: error.to_string(),
            settings: checked.as_ref().and_then(config::wrong).cloned(),
        }
    }

    /// In as many words as a menu has room for.
    pub fn in_short(&self) -> String {
        const ROOM: usize = 60;
        if let Some(wrong) = &self.settings {
            return wrong.place();
        }
        let line = self.text.lines().next().unwrap_or_default().trim();
        if line.chars().count() <= ROOM {
            return line.to_owned();
        }
        let cut: String = line.chars().take(ROOM).collect();
        // Not in the middle of a word, unless it is a long one, as a path.
        let end = cut.rfind(' ').filter(|end| *end > ROOM / 2);
        let cut = cut[..end.unwrap_or(cut.len())].trim_end_matches([' ', ',', ':', ';', '.']);
        format!("{cut}…")
    }
}

/// The `hidecore` this app came with. `None` for an app by itself, as
/// `cargo run` starts it: whoever runs that runs a daemon too.
pub fn command() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    // Windows gives a real path in a form that many programs do not take.
    let exe = if cfg!(windows) {
        exe
    } else {
        exe.canonicalize().ok()?
    };
    beside(&exe)
}

/// What says that the programs are in a whole hideCore: its `hidecore` starts
/// only that.
const WHOLE: &str = if cfg!(target_os = "linux") {
    "guest/hidecore-guest"
} else if cfg!(windows) {
    // What Cargo builds is in no folder of this name.
    "bin/hidecored.exe"
} else {
    "Info.plist"
};

fn beside(exe: &Path) -> Option<PathBuf> {
    let programs = exe.parent()?;
    let command = programs
        .join("hidecore")
        .with_extension(std::env::consts::EXE_EXTENSION);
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

/// How the engine does. `None` while nobody answers. Not for the window's thread.
pub fn status() -> Option<Status> {
    let mut client = Client::connect(&Paths::current()?.control_socket).ok()??;
    match client.ask(&ClientMessage::Status).ok()? {
        ServerMessage::Status(status) => Some(*status),
        _ => None,
    }
}

/// Runs `hidecore start` to its end.
pub fn start(command: &Path) -> io::Result<()> {
    run(command, &["start"])
}

/// Starts the daemon alone, as a login does: what sleeps goes on sleeping.
#[cfg(windows)]
pub fn start_at_login(command: &Path) -> io::Result<()> {
    run(command, &["start", hidecore_core::autostart::AT_LOGIN])
}

/// Runs `hidecore set-up`, for a daemon that runs already: a start that failed may
/// have left terminals and Docker without it.
pub fn set_up(command: &Path) -> io::Result<()> {
    run(command, &["set-up"])
}

/// Stops the daemon and starts it again, with what `config.toml` holds now. Nothing stops
/// if that is wrong.
pub fn restart(command: &Path) -> io::Result<()> {
    run(command, &["restart"])
}

/// Whether this computer lets hideCore make machines.
pub fn machines_are_allowed() -> bool {
    cfg!(feature = "testing") || hidecore_client::machines::are_allowed()
}

/// Has this computer allow machines, which asks for the password (ADR 0031).
pub fn allow_machines() -> io::Result<()> {
    hidecore(&["machine", "allow", "--yes"])
}

/// Has this computer let the engine have Kubernetes, which asks for the password and starts
/// hideCore again (ADR 0038, 9).
pub fn allow_kubernetes() -> io::Result<()> {
    hidecore(&["kubernetes", "allow", "--yes"])
}

/// Takes that back, which asks for the password too.
pub fn take_kubernetes_back() -> io::Result<()> {
    hidecore(&["kubernetes", "take-back"])
}

fn hidecore(args: &[&str]) -> io::Result<()> {
    let command = command().ok_or_else(|| {
        io::Error::other(format!(
            "this app is not in a whole hideCore: `hidecore {}` does it",
            args.join(" ")
        ))
    })?;
    run(&command, args)
}

fn run(command: &Path, args: &[&str]) -> io::Result<()> {
    let mut command = Command::new(command);
    #[cfg(windows)]
    hidecore_platform::windows::without_window(&mut command);
    let output = command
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
    sentence(text)
}

/// The same with an end, for a text of its own.
pub fn ended(error: &str) -> String {
    let text = sentence(error);
    if text.ends_with(['.', '!', '?']) {
        text
    } else {
        text + "."
    }
}

/// What an error says, as the beginning of a sentence. hideCore is written as it is.
pub fn sentence(text: &str) -> String {
    if text.starts_with("hideCore") {
        return text.to_owned();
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
    fn only_a_whole_one_has_the_command() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("hideCore");
        let exe = |name: &str| format!("{name}{}", std::env::consts::EXE_SUFFIX);
        // As Cargo leaves them, all in one folder.
        let programs = app.join("debug");
        fs::create_dir_all(&programs).unwrap();
        for name in ["hidecore", "hidecored", "hidecore-ui"] {
            fs::write(programs.join(exe(name)), "").unwrap();
        }
        assert_eq!(beside(&programs.join(exe("hidecore-ui"))), None);
        let whole = app.join(WHOLE);
        fs::create_dir_all(whole.parent().unwrap()).unwrap();
        fs::write(whole, "").unwrap();
        let programs = app.join("bin");
        fs::create_dir_all(&programs).unwrap();
        let app = programs.join(exe("hidecore-ui"));
        assert_eq!(beside(&app), None);
        fs::write(programs.join(exe("hidecore")), "").unwrap();
        assert_eq!(beside(&app), Some(programs.join(exe("hidecore"))));
    }

    #[test]
    fn a_menu_has_room_for_little() {
        let problem = |text: &str| Problem {
            text: text.to_owned(),
            settings: None,
        };
        let short = problem("The daemon is still stopping\nand more");
        assert_eq!(short.in_short(), "The daemon is still stopping");
        let long = problem(
            "Windows could not start the Linux that hideCore runs in: the disk is attached elsewhere",
        );
        assert_eq!(
            long.in_short(),
            "Windows could not start the Linux that hideCore runs in…"
        );
        let path = problem(&"ü".repeat(100)).in_short();
        assert_eq!(path.chars().count(), 61, "{path}");
        let wrong = Problem {
            settings: Some(Wrong {
                path: Path::new("home").join("config.toml").display().to_string(),
                line: Some((5, "fast = true".into())),
                problem: "unknown field".into(),
            }),
            ..long
        };
        assert_eq!(wrong.in_short(), "config.toml, line 5");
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
