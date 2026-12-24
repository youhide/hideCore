//! `hidecore machine` and `hidecore shell`.

use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::process::ExitCode;

use clap::{Subcommand, ValueEnum};
use hidecore_client::control::Client;
use hidecore_client::machines;
use hidecore_client::{show, ssh};
use hidecore_core::machine::{Choices, InUse, Progress, Session};
use hidecore_core::paths::Paths;
#[cfg(target_os = "linux")]
use hidecore_core::protocol::{ClientMessage, ServerMessage};

#[derive(Subcommand)]
pub enum MachineCommand {
    /// Makes a machine and starts it.
    Create {
        /// Its name, which is also its host name.
        name: String,
        /// ubuntu, debian, fedora, arch or alpine, or a release of one, as
        /// ubuntu:24.04. Without it, what the name says, or Ubuntu.
        #[arg(long)]
        distro: Option<String>,
        /// A folder it sees, instead of those in the settings: at the same path, on
        /// Windows C:\src at /mnt/c/src. `:ro` after it: only to read. Can be repeated. On Linux
        /// what breaks out of a machine with a folder can do what you can.
        #[arg(long, value_name = "PATH[:ro]")]
        share: Vec<String>,
        /// It sees none of this computer's folders.
        #[arg(long, conflicts_with = "share")]
        no_share: bool,
        /// The ports it listens on are not on this computer's localhost.
        #[arg(long)]
        no_ports: bool,
        /// Its programs cannot open windows on this computer's desktop. The same with
        /// --no-share.
        #[cfg(target_os = "linux")]
        #[arg(long)]
        no_windows: bool,
        /// It starts with hideCore, and does not go to sleep when nobody uses it:
        /// for what works without a port, as cron does.
        #[arg(long)]
        keep_running: bool,
    },
    /// Changes what was chosen for a machine.
    Set {
        name: String,
        what: What,
        /// keep-running: on, off (it sleeps when nobody uses it) or default (as
        /// config.toml says). commands: on or off, whether its programs may
        /// run commands on this computer, as you. ports: on or off. windows: on or off, whether
        /// its programs can open windows on this computer's desktop, on Linux. shares: default,
        /// none, or its own folders, each PATH or PATH:ro; for when it starts next.
        #[arg(required = true)]
        value: Vec<String>,
    },
    /// Has this computer set user IDs aside for machines, which it asks your
    /// password for once. Making the first machine asks the same.
    #[cfg(target_os = "linux")]
    Allow {
        /// Do not ask before the engine starts again.
        #[arg(long)]
        yes: bool,
    },
    /// The machines there are.
    #[command(visible_alias = "ls")]
    List,
    Start {
        name: String,
    },
    /// Shuts a machine down.
    Stop {
        name: String,
    },
    /// Deletes a machine and everything in it.
    #[command(visible_alias = "rm")]
    Delete {
        name: String,
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum What {
    KeepRunning,
    Ports,
    #[cfg(target_os = "linux")]
    Windows,
    Shares,
    #[value(alias = "mac-commands")]
    Commands,
}

/// Takes one choice as the command line has it.
fn choose(choices: &mut Choices, what: What, value: &[String], home: &Path) -> io::Result<()> {
    let words: Vec<_> = value.iter().map(String::as_str).collect();
    let on = match &*words {
        ["on"] => Some(true),
        ["off"] => Some(false),
        _ => None,
    };
    match (what, &*words) {
        (What::KeepRunning, ["default"]) => choices.keep_running = None,
        (What::KeepRunning, _) if on.is_some() => choices.keep_running = on,
        (What::KeepRunning, _) => return Err(io::Error::other("on, off or default?")),
        (What::Ports, _) => {
            choices.ports = on.ok_or_else(|| io::Error::other("on or off?"))?;
        }
        #[cfg(target_os = "linux")]
        (What::Windows, _) => {
            choices.windows = on.ok_or_else(|| io::Error::other("on or off?"))?;
        }
        (What::Shares, ["default"]) => choices.shares = None,
        (What::Commands, _) => return Err(io::Error::other("commands: on or off")),
        (What::Shares, ["none"]) => choices.shares = Some(Vec::new()),
        (What::Shares, folders) => {
            let folders = folders.iter().map(|folder| machines::share(folder, home));
            choices.shares = Some(folders.collect::<io::Result<_>>()?);
        }
    }
    Ok(())
}

pub fn connect(paths: &Paths) -> io::Result<Client> {
    Client::connect(&paths.control_socket)?
        .ok_or_else(|| io::Error::other("hideCore is not running: hidecore start"))
}

pub fn run(command: MachineCommand, paths: &Paths, home: &Path) -> io::Result<()> {
    let mut client = connect(paths)?;
    match command {
        #[cfg(target_os = "linux")]
        MachineCommand::Allow { yes } => {
            if !allow(&mut client, paths, yes)? {
                println!("Nothing changed.");
            }
        }
        MachineCommand::Create {
            name,
            distro,
            share,
            no_share,
            no_ports,
            #[cfg(target_os = "linux")]
            no_windows,
            keep_running,
        } => {
            #[cfg(not(target_os = "linux"))]
            let no_windows = false;
            let shares = share
                .iter()
                .map(|share| machines::share(share, home))
                .collect::<io::Result<Vec<_>>>()?;
            let own = no_share || !shares.is_empty();
            let choices = Choices {
                shares: own.then_some(shares),
                ports: !no_ports,
                keep_running: keep_running.then_some(true),
                // One without folders is to be apart from this computer.
                windows: !no_windows && !no_share,
            };
            let new = machines::new(&name, distro.as_deref(), choices, home)?;
            #[cfg(target_os = "linux")]
            if !machines::are_allowed() {
                if !io::stdin().is_terminal() {
                    return Err(io::Error::other(hidecore_core::subids::MISSING));
                }
                if !allow(&mut client, paths, false)? {
                    println!("No machine was made.");
                    return Ok(());
                }
            }
            let mut line = Line::default();
            let made = machines::create(&mut client, new, |progress| line.show(&progress));
            line.end();
            made?;
            println!("Starting {name}");
            // The other connection was the making's.
            machines::start(&mut connect(paths)?, &name)?;
            println!("{name} is running. A shell in it: hidecore shell {name}");
        }
        MachineCommand::List => {
            let machines = machines::list(&mut client)?;
            if machines.is_empty() {
                println!("No machines yet: hidecore machine create ubuntu makes one.");
                return Ok(());
            }
            let widest = |title: &str, lengths: &mut dyn Iterator<Item = usize>| {
                lengths.max().unwrap_or(0).max(title.len())
            };
            let name = widest("NAME", &mut machines.iter().map(|one| one.name.len()));
            let kind = widest(
                "SYSTEM",
                &mut machines.iter().map(|one| show::system(one).len()),
            );
            println!(
                "{:name$}  {:kind$}  {:7}  {:12}  PORTS",
                "NAME", "SYSTEM", "STATE", "IN USE BY"
            );
            for machine in &machines {
                let state = show::machine_state(machine).0.to_lowercase();
                // Its ports say more in their own column.
                let used = match machine.in_use(true) {
                    Some(InUse::Port(_)) | None => String::new(),
                    Some(_) if !machine.running => String::new(),
                    Some(used) => used.to_string(),
                };
                let line = format!(
                    "{:name$}  {:kind$}  {state:7}  {used:12}  {}",
                    machine.name,
                    show::system(machine),
                    show::machine_ports(machine)
                );
                println!("{}", line.trim_end());
            }
        }
        MachineCommand::Set { name, what, value } => {
            let machines = machines::list(&mut client)?;
            let machine = machines.into_iter().find(|machine| machine.name == name);
            let machine =
                machine.ok_or_else(|| io::Error::other(format!("no machine called {name}")))?;
            if what == What::Commands {
                let on = match value.iter().map(String::as_str).collect::<Vec<_>>()[..] {
                    ["on"] => true,
                    ["off"] => false,
                    _ => return Err(io::Error::other("commands: on or off")),
                };
                machines::allow_commands(&mut client, &name, on)?;
                if on {
                    println!(
                        "{} In {name}, `{} COMMAND` runs one now.",
                        machines::COMMANDS,
                        machines::ON_THIS_COMPUTER
                    );
                }
                return Ok(());
            }
            let mut choices = machine.choices;
            choose(&mut choices, what, &value, home)?;
            machines::choose(&mut client, &name, choices)?;
            if matches!(what, What::Shares) && machine.running {
                println!("{name} has its folders as they were until it starts again.");
            }
        }
        MachineCommand::Start { name } => machines::start(&mut client, &name)?,
        MachineCommand::Stop { name } => machines::stop(&mut client, &name)?,
        MachineCommand::Delete { name, yes } => {
            if !yes && !sure(&name)? {
                println!("Nothing deleted.");
                return Ok(());
            }
            machines::delete(&mut client, &name)?;
            println!("{name} is gone.");
        }
    }
    Ok(())
}

/// Sees to user IDs for machines, and has the engine start again with them. `false`
/// if the user would rather not.
#[cfg(target_os = "linux")]
fn allow(client: &mut Client, paths: &Paths, yes: bool) -> io::Result<bool> {
    let set_aside = machines::are_allowed();
    println!(
        "{}",
        if set_aside {
            "User IDs are set aside for machines already. The engine has to start again to have \
             them: containers that run now stop, and those with a restart policy come back."
        } else {
            machines::ALLOW
        }
    );
    if !yes {
        print!("Go on? [y/N] ");
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            return Ok(false);
        }
    }
    if !set_aside {
        crate::service::set_ids_aside(paths)?;
    }
    // Started at once: containers with a restart policy wait for it, and nobody else may
    // ask it for anything.
    for message in [ClientMessage::Stop, ClientMessage::Start] {
        if let ServerMessage::Error { message } = client.ask(&message)? {
            return Err(io::Error::other(message));
        }
    }
    println!("Machines have user IDs of their own now.");
    Ok(true)
}

fn sure(name: &str) -> io::Result<bool> {
    print!("This deletes {name} and every file in it.\nType its name to go on: ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(answer.trim() == name)
}

/// The step that is under way, with its bytes on the same line where somebody
/// watches.
#[derive(Default)]
pub struct Line {
    step: String,
    open: bool,
}

impl Line {
    pub fn show(&mut self, progress: &Progress) {
        match progress {
            Progress::Step { text } => {
                self.end();
                self.step.clone_from(text);
                print!("{text}");
                self.open = true;
            }
            Progress::Bytes { done, total } if io::stdout().is_terminal() && *total > 0 => {
                let (done, total) = (show::Size(*done), show::Size(*total));
                print!("\r\x1b[K{} ({done} of {total})", self.step);
            }
            Progress::Doing { done, total, .. } if io::stdout().is_terminal() && *total > 0 => {
                print!("\r\x1b[K{} ({}%)", self.step, done * 100 / total);
            }
            _ => {}
        }
        let _ = io::stdout().flush();
    }

    pub fn end(&mut self) {
        if std::mem::take(&mut self.open) {
            println!("");
        }
    }
}

#[derive(Subcommand)]
pub enum SshCommand {
    /// Adds a line to ~/.ssh/config by which `ssh` knows the machines, after
    /// asking.
    Setup {
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },
}

pub fn ssh(command: SshCommand, paths: &Paths, home: &Path) -> io::Result<()> {
    let SshCommand::Setup { yes } = command;
    let config = ssh::Config::new(home, &paths.data_dir);
    let file = config.file.display();
    if config.is_set_up()? {
        println!("{file} has the line already: ssh NAME.hidecore reaches a machine.");
        return Ok(());
    }
    if !yes {
        print!(
            "This puts a line at the top of {file}:\n\n    {}\n\nAdd it? [y/N] ",
            config.line()
        );
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            println!("Nothing changed.");
            return Ok(());
        }
    }
    config.set_up()?;
    println!("Done: ssh NAME.hidecore reaches a machine, and starts it if it sleeps.");
    Ok(())
}

/// `hidecore ssh-proxy`: `ssh` speaks to it, so nothing else may be said on its
/// output.
pub fn ssh_proxy(machine: String, paths: &Paths) -> io::Result<()> {
    match ssh::proxy(connect(paths)?, machine, io::stdin(), &mut io::stdout()) {
        // `ssh` left first.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}

/// `hidecore shell`: ends as the program in the machine does.
pub fn shell(
    machine: String,
    root: bool,
    command: Vec<String>,
    paths: &Paths,
) -> io::Result<ExitCode> {
    let folder = std::env::current_dir().ok();
    let terminal = hidecore_session::terminal();
    let is_at_one = terminal.is_some();
    let session = Session {
        machine,
        root,
        command,
        folder: folder.map(|folder| folder.to_string_lossy().into_owned()),
        terminal,
    };
    let (stream, early) = machines::begin(connect(paths)?, session)?;
    match hidecore_session::attend(stream, &early, is_at_one) {
        Ok(code) => Ok(ExitCode::from(u8::try_from(code).unwrap_or(1))),
        // As a program ends whose reader left.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(ExitCode::SUCCESS),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_from_words() {
        let home = std::env::temp_dir();
        let mut choices = Choices::default();
        let mut set = |what, words: &[&str]| {
            let words: Vec<_> = words.iter().map(|word| (*word).to_owned()).collect();
            choose(&mut choices, what, &words, &home).map(|()| choices.clone())
        };
        let kept = |choices: Choices| choices.keep_running;
        assert_eq!(kept(set(What::KeepRunning, &["on"]).unwrap()), Some(true));
        assert_eq!(kept(set(What::KeepRunning, &["default"]).unwrap()), None);
        assert!(set(What::KeepRunning, &["maybe"]).is_err());
        assert!(!set(What::Ports, &["off"]).unwrap().ports);
        assert!(set(What::Ports, &["on", "off"]).is_err());
        #[cfg(target_os = "linux")]
        assert!(set(What::Windows, &["on"]).unwrap().windows);
        let shares = set(What::Shares, &["~:ro"]).unwrap().shares.unwrap();
        assert!(shares.len() == 1 && shares[0].read_only);
        assert_eq!(set(What::Shares, &["none"]).unwrap().shares, Some(vec![]));
        assert_eq!(set(What::Shares, &["default"]).unwrap().shares, None);
    }
}
