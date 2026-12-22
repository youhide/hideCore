//! What programs in machines ask of the host (ADR 0023, 7), and what comes of it:
//! commands, for the machines that the user has allowed them, and web addresses.
//!
//! Which machines are allowed is only here, in a file of the host's, and is looked
//! up at each command. The guest is told nothing of it and cannot say otherwise.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hidecore_core::asks::{ADDRESSES_A_MINUTE, Answer, Ask, web_address};
use hidecore_core::guest::{AGENT_PORT, AgentMessage, HostMessage, STREAM_PORT, StreamTarget};
use hidecore_core::machine::{Machine, Share, Terminal};
use hidecore_core::model::EngineState;
use hidecore_core::protocol::encode;
use hidecore_session::own;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;
use tokio::sync::watch;

use crate::agent::Agent;
use crate::engine::{Backend, Engine};
use crate::machines::ForMachines;

const MINUTE: Duration = Duration::from_secs(60);

pub struct Commands {
    file: PathBuf,
    /// The machines whose programs may run commands here.
    allowed: watch::Sender<BTreeSet<String>>,
    /// When each machine had an address opened, for the last minute.
    opened: Mutex<HashMap<String, VecDeque<Instant>>>,
    /// Starts this very program, for [`own::enter`].
    ours: fn() -> io::Result<Command>,
    /// Opens a web address in the user's browser.
    browser: PathBuf,
}

impl Commands {
    /// Reads who is allowed from `file`. What cannot be read allows nobody.
    pub fn load(file: PathBuf) -> Self {
        let allowed = match std::fs::read(&file) {
            Ok(text) => serde_json::from_slice(&text).unwrap_or_else(|error| {
                log!("{}: {error}: no machine may run commands", file.display());
                BTreeSet::new()
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => BTreeSet::new(),
            Err(error) => {
                log!("{}: {error}: no machine may run commands", file.display());
                BTreeSet::new()
            }
        };
        Self {
            file,
            allowed: watch::Sender::new(allowed),
            opened: Mutex::default(),
            ours: || Ok(Command::new(std::env::current_exe()?)),
            browser: browser(),
        }
    }

    pub fn allows(&self, machine: &str) -> bool {
        self.allowed.borrow().contains(machine)
    }

    /// Allows a machine's programs to run commands here, or no longer. What of
    /// them still runs then is ended.
    pub fn allow(&self, machine: &str, on: bool) -> io::Result<()> {
        self.change(|allowed| {
            if on {
                allowed.insert(machine.to_owned());
            } else {
                allowed.remove(machine);
            }
        })
    }

    /// Forgets the machines that are gone: another one of the same name begins
    /// without.
    pub fn keep_only(&self, machines: &[Machine]) -> io::Result<()> {
        self.change(|allowed| {
            allowed.retain(|name| machines.iter().any(|machine| machine.name == *name));
        })
    }

    fn change(&self, change: impl FnOnce(&mut BTreeSet<String>)) -> io::Result<()> {
        let mut result = Ok(());
        self.allowed.send_if_modified(|allowed| {
            let mut new = allowed.clone();
            change(&mut new);
            if new == *allowed {
                return false;
            }
            result = self.write(&new);
            // One that is not to run any more does not, whatever the disk says.
            // One that is to run does once that is written down.
            if result.is_err() {
                new.retain(|name| allowed.contains(name));
            }
            let changed = new != *allowed;
            *allowed = new;
            changed
        });
        result
    }

    fn write(&self, allowed: &BTreeSet<String>) -> io::Result<()> {
        let text = serde_json::to_vec(allowed).map_err(io::Error::other)?;
        let new = self.file.with_extension("json.new");
        std::fs::write(&new, text)?;
        std::fs::rename(&new, &self.file)
    }

    /// Opens a web address in the browser, but not many of them.
    fn open(&self, machine: &str, address: &str, now: Instant) -> Result<(), String> {
        let address = web_address(address)?;
        let mut opened = self.opened.lock().expect("never poisoned");
        let times = opened.entry(machine.to_owned()).or_default();
        times.retain(|time| now.duration_since(*time) < MINUTE);
        if times.len() >= ADDRESSES_A_MINUTE {
            return Err(format!(
                "no more than {ADDRESSES_A_MINUTE} addresses are opened in a minute"
            ));
        }
        times.push_back(now);
        drop(opened);
        // It begins with http, so it is no option, and no file from there.
        let opened = Command::new(&self.browser)
            .arg(address)
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        match opened {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!("the browser could not be opened ({status})")),
            Err(error) => Err(format!("the browser could not be opened: {error}")),
        }
    }
}

fn browser() -> PathBuf {
    if cfg!(target_os = "macos") {
        "/usr/bin/open".into()
    } else {
        "/usr/bin/xdg-open".into()
    }
}

/// Answers the machines for as long as the daemon runs.
pub async fn answer<B: Backend>(engine: Arc<Engine<B>>, host: Arc<ForMachines>) {
    let mut state = engine.state();
    loop {
        if *state.borrow_and_update() == EngineState::Running {
            if let Err(error) = follow(&engine, &host).await {
                log!("what machines ask: {error}");
            }
            // Still running: the connection broke, not the guest. Try again.
            if *state.borrow() == EngineState::Running {
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        }
        if state.changed().await.is_err() {
            return;
        }
    }
}

/// One subscription, until the guest goes away.
async fn follow<B: Backend>(engine: &Arc<Engine<B>>, host: &Arc<ForMachines>) -> io::Result<()> {
    let Some(stream) = engine.connect_running(AGENT_PORT).await? else {
        return Ok(());
    };
    let mut agent = Agent::greet(stream).await?;
    agent.send(&HostMessage::Asks).await?;
    loop {
        match agent.next().await {
            Ok(AgentMessage::Asked { id, machine, ask }) => {
                let (engine, host) = (engine.clone(), host.clone());
                tokio::spawn(async move {
                    if let Err(error) = one(&engine, &host, id, &machine, ask).await {
                        log!("machine {machine}: what it asked: {error}");
                    }
                });
            }
            Ok(other) => return Err(io::Error::other(format!("unexpected {other:?}"))),
            // The guest powered off.
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(error),
        }
    }
}

/// Answers one, and carries its command to its end.
async fn one<B: Backend>(
    engine: &Arc<Engine<B>>,
    host: &ForMachines,
    id: u64,
    machine: &str,
    ask: Ask,
) -> io::Result<()> {
    let Some(mut guest) = engine.connect_running(STREAM_PORT).await? else {
        return Ok(());
    };
    let target = StreamTarget::Asked { id };
    guest
        .write_all(&encode(&target).map_err(io::Error::other)?)
        .await?;
    let Some(commands) = engine.commands.get() else {
        return say(
            &mut guest,
            Err("hideCore is only starting there".to_owned()),
        )
        .await;
    };
    let (command, folder, terminal) = match ask {
        Ask::Open { address } => {
            let (engine, name) = (engine.clone(), machine.to_owned());
            let open = move || {
                let commands = engine.commands.get().expect("it was there");
                commands.open(&name, &address, Instant::now())
            };
            let opened = tokio::task::spawn_blocking(open)
                .await
                .map_err(io::Error::other)?;
            return say(&mut guest, opened).await;
        }
        Ask::Run {
            command,
            folder,
            terminal,
        } => (command, folder, terminal),
    };

    // From before it is looked up, so that no change is missed.
    let mut allowed = commands.allowed.subscribe();
    if !allowed.borrow_and_update().contains(machine) {
        return say(
            &mut guest,
            Err(format!(
                "{machine} may not run commands there. On your computer, `hidecore machine set \
                 {machine} mac-commands on` lets it"
            )),
        )
        .await;
    }
    let machines = engine.machines();
    let shares = machines
        .borrow()
        .iter()
        .find(|one| one.name == machine)
        .and_then(|one| one.choices.shares.clone())
        .unwrap_or_else(|| host.shares.clone());
    let folder = folder_here(folder.as_deref(), &shares, &host.hidden);
    // What it was given may be a secret: only its name.
    let name = command.first().map_or("a shell", String::as_str);
    log!(
        "machine {machine} runs a command here: {}",
        name.escape_debug()
    );
    let (program, leader) = match run(commands, command, &folder, terminal.as_ref()) {
        Ok(started) => started,
        Err(error) => return say(&mut guest, Err(error.to_string())).await,
    };
    let _activity = engine.activity();
    let (ours, theirs) = UnixStream::pair()?;
    let theirs = theirs.into_std()?;
    theirs.set_nonblocking(false)?;
    let carrying =
        tokio::task::spawn_blocking(move || program.carry(theirs, |times| leader.end(times)));
    let mut state = engine.state();
    let carried = async {
        say(&mut guest, Ok(())).await?;
        tokio::select! {
            result = hidecore_stream::relay(ours, guest) => match result {
                // The machine may have stopped.
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::BrokenPipe
                            | io::ErrorKind::ConnectionReset
                            | io::ErrorKind::UnexpectedEof
                    ) =>
                {
                    Ok(())
                }
                result => result,
            },
            _ = state.wait_for(|state| *state == EngineState::Stopped) => Ok(()),
            _ = allowed.wait_for(|allowed| !allowed.contains(machine)) => Ok(()),
        }
    }
    .await;
    // Its client is gone by now, so it ends.
    let _ = carrying.await;
    carried
}

async fn say(guest: &mut UnixStream, result: Result<(), String>) -> io::Result<()> {
    let answer = match result {
        Ok(()) => Answer::Done,
        Err(message) => Answer::Refused { message },
    };
    guest
        .write_all(&encode(&answer).map_err(io::Error::other)?)
        .await
}

/// The folder here for a command from a folder there: the same, if the machine
/// has it from here. `/etc` there is another than here.
fn folder_here(folder: Option<&str>, shares: &[Share], hidden: &[String]) -> PathBuf {
    let is_plain = |path: &Path| {
        path.is_absolute()
            && path
                .components()
                .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
    };
    folder
        .map(Path::new)
        .filter(|path| is_plain(path))
        .filter(|path| shares.iter().any(|share| path.starts_with(&share.path)))
        .filter(|path| !hidden.iter().any(|hidden| path.starts_with(hidden)))
        .filter(|path| path.is_dir())
        .map(Path::to_owned)
        .or_else(std::env::home_dir)
        .unwrap_or_else(|| "/".into())
}

/// Starts a command as this process's user, which is never root, through the
/// user's shell, for the PATH a login has.
fn run(
    commands: &Commands,
    command: Vec<String>,
    folder: &Path,
    terminal: Option<&Terminal>,
) -> io::Result<(hidecore_session::Program, own::Leader)> {
    if rustix::process::geteuid().is_root() {
        return Err(io::Error::other(
            "hideCore runs as root, and no command does",
        ));
    }
    let shell = std::env::var_os("SHELL").map(PathBuf::from);
    let shell = shell.filter(|shell| shell.is_absolute() && shell.is_file());
    let shell = shell.unwrap_or_else(|| "/bin/sh".into());
    let (shell, args) = through(&shell, command);
    own::start((commands.ours)()?, &shell, args, folder, terminal)
}

/// How a login shell is had to run `command`, each of its words as it is.
fn through(shell: &Path, command: Vec<String>) -> (PathBuf, Vec<String>) {
    let name = shell.file_name().unwrap_or_default().to_string_lossy();
    let mut args = vec!["-l".to_owned()];
    if command.is_empty() {
        return (shell.to_owned(), args);
    }
    let (shell, name) = match &*name {
        "sh" | "bash" | "zsh" | "ksh" | "dash" | "fish" => (shell.to_owned(), name.into_owned()),
        // One whose language is not known.
        _ => ("/bin/sh".into(), "sh".to_owned()),
    };
    args.push("-c".to_owned());
    if name == "fish" {
        args.push("exec $argv".to_owned());
    } else {
        args.extend(["exec \"$@\"".to_owned(), name]);
    }
    args.extend(command);
    (shell, args)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn commands(folder: &Path) -> Commands {
        Commands::load(folder.join("commands.json"))
    }

    fn machine(name: &str) -> Machine {
        let machine = serde_json::json!({
            "name": name, "distro": "ubuntu", "release": "26.04", "running": true,
        });
        serde_json::from_value(machine).unwrap()
    }

    #[test]
    fn nobody_is_allowed_until_the_user_says_so() {
        let folder = tempfile::tempdir().unwrap();
        let commands = commands(folder.path());
        assert!(!commands.allows("dev"));
        commands.allow("dev", true).unwrap();
        commands.allow("web", true).unwrap();
        assert!(commands.allows("dev") && !commands.allows("dev2"));
        // Also for the next daemon.
        let commands = Commands::load(folder.path().join("commands.json"));
        assert!(commands.allows("dev"));
        commands.allow("dev", false).unwrap();
        assert!(!commands.allows("dev"));
        // A machine that is gone leaves nothing to the next of its name.
        commands.keep_only(&[machine("dev")]).unwrap();
        assert!(!commands.allows("web"));
        commands.keep_only(&[machine("web")]).unwrap();
        assert!(!commands.allows("web"));
    }

    #[test]
    fn a_file_that_cannot_be_read_or_written_allows_nobody() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("commands.json");
        std::fs::write(&file, "\"dev\"").unwrap();
        assert!(!Commands::load(file).allows("dev"));

        let gone = folder.path().join("gone");
        std::fs::create_dir(&gone).unwrap();
        let commands = commands(&gone);
        commands.allow("dev", true).unwrap();
        std::fs::remove_dir_all(&gone).unwrap();
        assert!(commands.allow("web", true).is_err());
        assert!(!commands.allows("web"));
        // But it is taken away.
        assert!(commands.allow("dev", false).is_err());
        assert!(!commands.allows("dev"));
    }

    #[test]
    fn a_few_addresses_a_minute() {
        let folder = tempfile::tempdir().unwrap();
        let mut commands = commands(folder.path());
        let seen = folder.path().join("seen");
        commands.browser = folder.path().join("browser");
        let script = format!("#!/bin/sh\necho \"$# $1\" >> {}\n", seen.display());
        std::fs::write(&commands.browser, script).unwrap();
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(&commands.browser, mode).unwrap();

        let now = Instant::now();
        let open = |machine, address, after| {
            commands.open(machine, address, now + Duration::from_secs(after))
        };
        // What is no address counts for nothing, and reaches no program.
        assert!(open("dev", "-a Calculator", 0).is_err());
        for _ in 0..ADDRESSES_A_MINUTE {
            assert_eq!(open("dev", "https://example.com/a?b", 0), Ok(()));
        }
        assert!(open("dev", "https://example.com", 59).is_err());
        assert_eq!(open("other", "https://example.com/other", 59), Ok(()));
        assert_eq!(open("dev", "https://example.com/later", 61), Ok(()));
        let seen = std::fs::read_to_string(seen).unwrap();
        let mut expected = vec!["1 https://example.com/a?b"; ADDRESSES_A_MINUTE];
        expected.extend(["1 https://example.com/other", "1 https://example.com/later"]);
        assert_eq!(seen.lines().collect::<Vec<_>>(), expected);
    }

    #[test]
    fn the_same_folder_only_where_it_is_the_same() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().to_str().unwrap();
        std::fs::create_dir_all(folder.path().join("home/.hidecore/x")).unwrap();
        std::fs::create_dir_all(folder.path().join("home/Git")).unwrap();
        let shares = [Share {
            path: format!("{path}/home"),
            read_only: false,
        }];
        let hidden = [format!("{path}/home/.hidecore")];
        let here = |folder: &str| folder_here(Some(folder), &shares, &hidden);
        let git = format!("{path}/home/Git");
        assert_eq!(here(&git), Path::new(&git));
        let home = std::env::home_dir().unwrap();
        for other in [
            "/etc",
            "Git",
            &format!("{path}/home/none"),
            &format!("{path}/home/Git/../../home"),
            &format!("{path}/homes"),
            &format!("{path}/home/.hidecore/x"),
        ] {
            assert_eq!(here(other), home, "{other}");
        }
        assert_eq!(folder_here(None, &shares, &hidden), home);
    }

    #[test]
    fn the_words_of_a_command_stay_as_they_are() {
        let folder = tempfile::tempdir().unwrap();
        let hostile = ["a b", "$(id)", "`id`", "'\"\\", "-c", "", ";id", "*"];
        let mut command = vec!["printf".to_owned(), "%s\n".to_owned()];
        command.extend(hostile.map(str::to_owned));
        for shell in ["/bin/sh", "/bin/bash", "/usr/bin/zsh", "/usr/bin/fish"] {
            if !Path::new(shell).exists() {
                continue;
            }
            let (shell, args) = through(Path::new(shell), command.clone());
            let output = Command::new(&shell)
                .args(args)
                .env("HOME", folder.path())
                .output()
                .unwrap();
            let said = String::from_utf8(output.stdout).unwrap();
            assert_eq!(said, hostile.map(|word| format!("{word}\n")).concat());
        }
        let csh = through(Path::new("/bin/tcsh"), command);
        assert_eq!(csh.0, Path::new("/bin/sh"));
        let shell = through(Path::new("/bin/tcsh"), Vec::new());
        assert_eq!(shell, ("/bin/tcsh".into(), vec!["-l".to_owned()]));
    }
}
