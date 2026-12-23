//! `hidecored` as the launch agent of hideCore.app (ADR 0013).

use std::fs;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use hidecore_client::control::Client;
use hidecore_core::login;
use hidecore_core::paths::Paths;
use hidecore_platform::macos::agent::{self, AgentStatus};

use super::{quit_daemon, wait_until_gone};

/// What this kind of computer is called.
pub const COMPUTER: &str = "Mac";
/// What the engine runs in.
pub const HOST: &str = "VM";
/// Where the bundle has Docker's tools.
pub const TOOLS: &str = "Resources/docker";

/// The `Contents` folder of the hideCore.app this `hidecore` is in.
pub fn app() -> io::Result<PathBuf> {
    let bundle = bundle()?;
    if !bundle.join("Info.plist").is_file() {
        return Err(io::Error::other(
            "not in hideCore.app: run the app's own hidecore \
             (scripts/bundle.sh builds one), or run hidecored yourself",
        ));
    }
    Ok(bundle)
}

/// The `Contents` folder of the hideCore.app this `hidecore` would be in.
fn bundle() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?.canonicalize()?;
    Ok(exe
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_default())
}

/// Starts this app's daemon, in the place of one of another version.
pub fn start(paths: &Paths, bundle: &Path) -> io::Result<()> {
    if has_agent()? {
        register(paths)
    } else {
        run_daemon(paths, bundle)
    }
}

/// Stops the daemon. `false` where none runs.
pub fn stop(paths: &Paths) -> io::Result<bool> {
    if is_on() {
        unregister(paths)?;
        return Ok(true);
    }
    // One the user has yet to allow would start as soon as they do.
    if agent::status() == AgentStatus::RequiresApproval {
        agent::unregister().map_err(io::Error::other)?;
    }
    quit_daemon(paths)
}

/// The app is the user's to delete, and nothing else is lying about.
pub fn tidy(_: &Paths) -> io::Result<()> {
    Ok(())
}

/// macOS has one launch agent for all of this app's copies.
pub fn is_ours(_: &Path) -> bool {
    true
}

/// Whether macOS has the daemon, to start it when the user logs in.
fn is_on() -> bool {
    agent::status() == AgentStatus::Enabled
}

/// Whether a daemon that does not answer is to run: not one that the user does not want
/// at login (ADR 0035).
pub fn is_due(paths: &Paths) -> bool {
    is_on() && login::is_asked(&paths.run_dir)
}

/// Opens a file in the user's editor and waits.
pub fn editor() -> Command {
    let mut command = Command::new("open");
    command.args(["-W", "-t"]);
    command
}

/// What `hidecore delete` deletes.
pub struct Data(PathBuf);

impl Data {
    #[expect(clippy::unnecessary_wraps, reason = "as on Windows")]
    pub fn of(paths: &Paths) -> io::Result<Self> {
        Ok(Self(paths.data_dir.clone()))
    }

    /// Where it is, for who is asked.
    pub fn place(&self) -> String {
        self.0.display().to_string()
    }

    pub fn remove(&self) -> io::Result<()> {
        match fs::remove_dir_all(&self.0) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

/// Registers this app's daemon with launchd, which starts it.
///
/// launchd runs only the daemon it registered, by its signature, and an ad
/// hoc signature is new with each build. It keeps the old one even of an
/// agent that was unregistered: it refuses the new daemon, corrects its
/// record when it tries again ten seconds later, and takes the daemon
/// once it is registered after that.
fn register(paths: &Paths) -> io::Result<()> {
    if agent::status() == AgentStatus::Enabled {
        unregister(paths)?;
    }
    register_once(paths)?;
    match Client::wait(&paths.control_socket, REFUSED_AFTER) {
        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
            unregister(paths)?;
            register_once(paths)
        }
        answer => answer.map(drop),
    }
}

/// Longer than launchd takes to try again. A daemon answers within a
/// second of its start; one that is slower than this on a busy Mac is
/// started again, and loses nothing.
const REFUSED_AFTER: Duration = Duration::from_secs(15);

fn register_once(paths: &Paths) -> io::Result<()> {
    // Or the daemon takes this for a login. Also for later: once it is allowed, it starts.
    login::ask(&paths.run_dir)?;
    // Before its first registration an agent reads as not found.
    if agent::status() == AgentStatus::RequiresApproval {
        return Err(needs_approval());
    }
    agent::register().map_err(io::Error::other)?;
    if agent::status() == AgentStatus::RequiresApproval {
        return Err(needs_approval());
    }
    Ok(())
}

fn unregister(paths: &Paths) -> io::Result<()> {
    agent::unregister().map_err(io::Error::other)?;
    wait_until_gone(paths)
}

/// Runs the daemon of an app without an agent: a local build, which has
/// no signature that lasts (ADR 0013). It outlives this program and its
/// terminal, and ends with the login.
fn run_daemon(paths: &Paths, bundle: &Path) -> io::Result<()> {
    // One of another version.
    quit_daemon(paths)?;
    Command::new(bundle.join("MacOS/hidecored"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .current_dir("/")
        .process_group(0)
        .spawn()
        .map(drop)
}

/// Whether the hideCore.app of this `hidecore` has a launch agent.
fn has_agent() -> io::Result<bool> {
    Ok(bundle()?
        .join("Library/LaunchAgents")
        .join(agent::AGENT_PLIST)
        .is_file())
}

/// The user turned hideCore off in Login Items, or has yet to allow it.
fn needs_approval() -> io::Error {
    agent::open_login_items();
    io::Error::other("allow hideCore in System Settings, General, Login Items, then start it again")
}
