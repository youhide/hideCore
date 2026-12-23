//! `/var/run/docker.sock`, where tools look that know no Docker contexts: it leads to
//! hideCore once the user asks for it (ADR 0034).

use std::fs;
use std::io;
use std::thread::sleep;
use std::time::{Duration, Instant};

use hidecore_core::paths::Paths;
use hidecore_helper::{Order, ask, leads_to, note};
use hidecore_platform::macos::agent::{self, AgentStatus};

use crate::service;

/// How long the user may take to allow the helper.
const TO_ALLOW: Duration = Duration::from_secs(5 * 60);
/// How long launchd may take to listen for one that was allowed.
const TO_LISTEN: Duration = Duration::from_secs(15);
const AGAIN: Duration = Duration::from_millis(500);

const WHERE: &str = "System Settings, General, Login Items";

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Switch {
    On,
    Off,
}

pub fn run(switch: Switch, paths: &Paths) -> io::Result<()> {
    match switch {
        Switch::On => on(paths),
        Switch::Off => off(paths),
    }
}

fn on(paths: &Paths) -> io::Result<()> {
    if !service::has_helper()? {
        return Err(io::Error::other(
            "this hideCore was built on this Mac and has no helper: only a release does",
        ));
    }
    allowed()?;
    let begun = Instant::now();
    while let Err(error) = ask(Order::Take) {
        let not_yet = matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
        );
        if !not_yet || begun.elapsed() > TO_LISTEN {
            return Err(error);
        }
        sleep(AGAIN);
    }
    fs::write(note(&paths.data_dir), "")?;
    println!("/var/run/docker.sock leads to hideCore now.");
    Ok(())
}

/// Registers the helper, and waits until the user allows it.
fn allowed() -> io::Result<()> {
    if agent::helper_status() == AgentStatus::Enabled {
        return Ok(());
    }
    let refused = agent::register_helper();
    let begun = Instant::now();
    let mut asked = false;
    loop {
        match agent::helper_status() {
            AgentStatus::Enabled => return Ok(()),
            AgentStatus::RequiresApproval if begun.elapsed() < TO_ALLOW => {
                if !asked {
                    asked = true;
                    println!("Allow hideCore in {WHERE}. This waits for it.");
                    agent::open_login_items();
                }
            }
            AgentStatus::RequiresApproval => {
                return Err(io::Error::other(format!(
                    "hideCore was not allowed in {WHERE}: try again once it is"
                )));
            }
            AgentStatus::NotRegistered | AgentStatus::NotFound => {
                let why = refused.err().unwrap_or_else(|| "macOS lost it".to_owned());
                return Err(io::Error::other(format!("hideCore's helper: {why}")));
            }
        }
        sleep(AGAIN);
    }
}

fn off(paths: &Paths) -> io::Result<()> {
    forget(paths)?;
    let was_ours = leads_to(&paths.docker_socket);
    withdraw()?;
    if was_ours {
        println!("/var/run/docker.sock is again as it was before hideCore.");
    } else {
        println!("/var/run/docker.sock does not lead to hideCore.");
    }
    Ok(())
}

/// The user no longer wants the link.
pub fn forget(paths: &Paths) -> io::Result<()> {
    match fs::remove_file(note(&paths.data_dir)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Gives the link back and takes the helper out of the system. The next start has both
/// again, unless the user no longer wants them.
pub fn withdraw() -> io::Result<()> {
    let given = match agent::helper_status() {
        AgentStatus::Enabled => ask(Order::GiveBack),
        AgentStatus::RequiresApproval => Ok(()),
        AgentStatus::NotRegistered | AgentStatus::NotFound => return Ok(()),
    };
    agent::unregister_helper().map_err(io::Error::other)?;
    given.map_err(|error| {
        io::Error::other(format!(
            "/var/run/docker.sock still leads to hideCore, until this Mac starts again: {error}"
        ))
    })
}

/// Before a start: has the helper of a user who wants the link, as after an upgrade that
/// removed it. The daemon then asks it. Nobody waits here for the user to allow it.
pub fn again(paths: &Paths) {
    let wanted = note(&paths.data_dir).exists() && service::has_helper().unwrap_or(false);
    if !wanted || agent::helper_status() == AgentStatus::Enabled {
        return;
    }
    if agent::register_helper().is_err() {
        println!(
            "/var/run/docker.sock does not lead to hideCore: allow hideCore in {WHERE}, then run \
             `hidecore docker-socket on`."
        );
    }
}
