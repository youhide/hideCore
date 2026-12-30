//! `hidecore machine` and `hidecore shell`.

use std::io::{self, IsTerminal, Write};
use std::num::NonZero;
use std::path::Path;
use std::process::ExitCode;

use clap::{Subcommand, ValueEnum};
use hidecore_client::computers::HIDEOS;
use hidecore_client::control::Client;
use hidecore_client::live::Snapshot;
use hidecore_client::show::{AnyMachine, MachineColumn};
use hidecore_client::{computers, machines, show, ssh};
use hidecore_core::computer::{Computer, Order};
use hidecore_core::config::Config;
use hidecore_core::machine::{
    Choices, InUse, Machine, MachineJob, Progress, Session, check_name, check_snapshot_name,
};
use hidecore_core::paths::Paths;
#[cfg(target_os = "linux")]
use hidecore_core::protocol::{ClientMessage, ServerMessage};
use hidecore_core::usb::NAMES;

use crate::devices;

#[derive(Subcommand)]
pub enum MachineCommand {
    /// Makes a machine and starts it.
    Create {
        /// Its name, which is also its host name.
        name: String,
        /// ubuntu, debian, fedora, arch or alpine, or a release of one, as
        /// ubuntu:24.04. Without it, what the name says, or Ubuntu. Or hideos: a whole
        /// computer with a desktop, on an Intel Mac.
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
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        #[arg(long)]
        no_windows: bool,
        /// It starts with hideCore, and does not go to sleep when nobody uses it:
        /// for what works without a port, as cron does.
        #[arg(long)]
        keep_running: bool,
        /// It gets /dev/kvm, so that programs in it can run virtual machines: Android's
        /// emulator, QEMU, Firecracker.
        #[arg(long)]
        virtual_machines: bool,
    },
    /// Changes what was chosen for a machine.
    Set {
        name: String,
        what: What,
        /// keep-running: on, off (it sleeps when nobody uses it) or default (as
        /// config.toml says). commands: on or off, whether its programs may
        /// run commands on this computer, as you. ports: on or off. windows: on or off, whether
        /// its programs can open windows on this computer's desktop, on Linux, and on a Mac once
        /// Settings has them on. virtual-machines: on or off, whether it gets /dev/kvm; for when
        /// it starts next. shares: default, none, or its own folders, each PATH or PATH:ro; for
        /// when it starts next. devices: none, or the serial ports that it gets while they are
        /// plugged in, as `hidecore device list` calls them; one that this computer still has
        /// goes to Linux.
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
    /// Starts a machine.
    Start { name: String },
    /// Opens the window with the screen of a machine that has one, such as hideOS. Closing it
    /// leaves the machine on.
    // On Linux there is none until hideOS is offered there.
    #[cfg(unix)]
    #[command(hide = cfg!(target_os = "linux"))]
    Show { name: String },
    /// Shuts a machine down.
    Stop {
        name: String,
        /// Of a machine with a screen: end it at once, as when the power goes. What its
        /// programs have not saved is lost.
        #[cfg(unix)]
        #[arg(long, hide = cfg!(target_os = "linux"))]
        cut: bool,
    },
    /// Keeps a machine's files as they are, to go back to later. Before an upgrade, for
    /// example. It is no backup: it is on the same disk, and goes with the machine.
    Snapshot {
        name: String,
        /// What to call it. Without it, the date and the time.
        snapshot: Option<String>,
        /// Shut the machine down and start it again without asking, where that is needed.
        #[arg(long)]
        stop: bool,
    },
    /// The snapshots of a machine.
    Snapshots { name: String },
    /// Has a machine's files be as they were in a snapshot. What changed since is lost.
    Back {
        name: String,
        snapshot: String,
        /// Keep it as it is now, too, as one more snapshot.
        #[arg(long)]
        keep: bool,
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },
    /// Makes a second machine with the files of one.
    Copy {
        name: String,
        /// The name of the second one.
        second: String,
        /// Of this snapshot, and not of the machine as it is.
        #[arg(long, value_name = "SNAPSHOT")]
        from: Option<String>,
        /// Shut the first one down and start it again without asking, where that is needed.
        #[arg(long)]
        stop: bool,
    },
    /// Deletes a snapshot of a machine.
    Forget {
        name: String,
        snapshot: String,
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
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
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Windows,
    Shares,
    #[value(alias = "mac-commands")]
    Commands,
    VirtualMachines,
    Devices,
}

/// Makes a whole computer with hideOS, and opens its window.
fn create_computer(client: &mut Client, paths: &Paths, name: &str) -> io::Result<()> {
    let cpus = std::thread::available_parallelism().map_or(1, NonZero::get);
    let choices = computers::choices(cpus);
    let new = computers::new(name, choices)?;
    let status = client.status()?;
    let machines = status.machines.iter().map(|one| &one.name);
    let mut all = machines.chain(status.computers.iter().map(|one| &one.name));
    if all.any(|taken| taken == name) {
        let taken = format!("a machine called {name} exists already");
        return Err(io::Error::other(taken));
    }
    println!("{}", computers::takes(new.kept.choices.memory));
    let mut line = Line::default();
    let made = computers::create(client, new, |progress| line.show(&progress));
    line.end();
    made?;
    println!("Starting {name}");
    // The other connection was the making's.
    computers::order(&mut connect(paths)?, name, Order::Show)?;
    println!("{name} is on, in a window of its own: hidecore machine show {name}");
    Ok(())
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
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        (What::Windows, _) => {
            choices.windows = on.ok_or_else(|| io::Error::other("on or off?"))?;
        }
        (What::VirtualMachines, _) => {
            choices.virtual_machines = on.ok_or_else(|| io::Error::other("on or off?"))?;
        }
        (What::Shares, ["default"]) => choices.shares = None,
        (What::Commands, _) => return Err(io::Error::other("commands: on or off")),
        (What::Devices, _) => return Err(io::Error::other("devices: none, or their names")),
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
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            no_windows,
            keep_running,
            virtual_machines,
        } => {
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            let no_windows = false;
            let of_that_name = distro.is_none() && name == HIDEOS;
            if of_that_name || distro.as_deref() == Some(HIDEOS) {
                let apart = no_share || no_ports || keep_running || virtual_machines;
                if apart || !share.is_empty() {
                    return Err(io::Error::other(
                        "hideOS is a whole computer, which these options are not for",
                    ));
                }
                return create_computer(&mut client, paths, &name);
            }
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
                virtual_machines,
                devices: Vec::new(),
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
            let status = client.status()?;
            let snapshot = Snapshot {
                machines: status.machines.into(),
                computers: status.computers.into(),
                ..Snapshot::default()
            };
            let machines = show::machines(&snapshot, "", MachineColumn::Name, false);
            if machines.is_empty() {
                println!("No machines yet: hidecore machine create ubuntu makes one.");
                return Ok(());
            }
            let widest = |title: &str, lengths: &mut dyn Iterator<Item = usize>| {
                lengths.max().unwrap_or(0).max(title.len())
            };
            let name = widest("NAME", &mut machines.iter().map(|one| one.name().len()));
            let kind = widest("SYSTEM", &mut machines.iter().map(|one| one.system().len()));
            println!(
                "{:name$}  {:kind$}  {:11}  {:12}  PORTS",
                "NAME", "SYSTEM", "STATE", "IN USE BY"
            );
            for machine in &machines {
                let state = machine.state().0.to_lowercase();
                // Its ports say more in their own column.
                let used = match machine {
                    AnyMachine::Linux(one) if matches!(one.in_use(true), Some(InUse::Port(_))) => {
                        String::new()
                    }
                    _ => machine.used(true),
                };
                let line = format!(
                    "{:name$}  {:kind$}  {state:11}  {used:12}  {}",
                    machine.name(),
                    machine.system(),
                    machine.ports()
                );
                println!("{}", line.trim_end());
            }
        }
        MachineCommand::Set { name, what, value } => {
            let machine = find(&mut client, &name)?;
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
            let before = machine.choices.virtual_machines;
            let mut choices = machine.choices;
            match (what, &*value) {
                (What::Devices, [none]) if none == "none" => choices.devices.clear(),
                (What::Devices, _) => {
                    choices.devices = devices::for_machine(&mut client, &choices.devices, &value)?;
                }
                _ => choose(&mut choices, what, &value, home)?,
            }
            let devices = choices.devices.clone();
            let changes = choices.virtual_machines != before;
            machines::choose(&mut client, &name, choices)?;
            match what {
                What::Devices => {
                    for name in devices {
                        println!("{NAMES}/{name}");
                    }
                }
                What::Shares if machine.running => {
                    println!("{name} has its folders as they were until it starts again.");
                }
                What::VirtualMachines if machine.running && changes => {
                    println!("That counts once {name} has stopped and starts again.");
                }
                _ => {}
            }
        }
        MachineCommand::Start { name } => match computer(&mut client, &name)? {
            // It has its window as it starts.
            Some(_) => computers::start(&mut client, &name, || {
                println!("{name} turns off, and starts then.");
            })?,
            None => machines::start(&mut client, &name)?,
        },
        #[cfg(unix)]
        MachineCommand::Show { name } => {
            if computer(&mut client, &name)?.is_none() {
                find(&mut client, &name)?;
                let shell = format!("{name} has no screen: hidecore shell {name}");
                return Err(io::Error::other(shell));
            }
            computers::order(&mut client, &name, Order::Show)?;
        }
        MachineCommand::Stop {
            name,
            #[cfg(unix)]
            cut,
        } => {
            #[cfg(not(unix))]
            let cut = false;
            match computer(&mut client, &name)? {
                Some(_) if cut => computers::cut(&mut client, &name)?,
                Some(_) => {
                    println!("{name} was told to turn off. It may ask something on its screen.");
                    computers::order(&mut client, &name, Order::TurnOff)?;
                }
                None => machines::stop(&mut client, &name)?,
            }
        }
        MachineCommand::Snapshot {
            name,
            snapshot,
            stop,
        } => {
            let machine = find(&mut client, &name)?;
            let snapshot = snapshot.unwrap_or_else(|| machines::snapshot_name(&machine.snapshots));
            check_snapshot_name(&snapshot).map_err(io::Error::other)?;
            if machine.snapshots.iter().any(|one| one.name == snapshot) {
                let taken = format!("{name} has a snapshot called {snapshot} already");
                return Err(io::Error::other(taken));
            }
            let Some(stop) = may_stop(&mut client, &machine, stop)? else {
                println!("No snapshot was taken.");
                return Ok(());
            };
            if machine.running && machine.clones {
                println!("{}", machines::AS_IF_THE_POWER_HAD_GONE);
            }
            let job = MachineJob::Snapshot {
                name: name.clone(),
                snapshot: snapshot.clone(),
                stop,
            };
            work(&mut client, job)?;
            println!("{name} has the snapshot {snapshot}.");
            let config = Config::load(paths).unwrap_or_default();
            if let Some(folders) = machines::not_in_it(&machines::folders(&machine, &config, home))
            {
                println!("{folders}");
            }
        }
        MachineCommand::Snapshots { name } => {
            let machine = find(&mut client, &name)?;
            if machine.snapshots.is_empty() {
                println!("{name} has none: hidecore machine snapshot {name} takes one.");
                return Ok(());
            }
            let lengths = machine.snapshots.iter().map(|one| one.name.len());
            let widest = lengths.max().unwrap_or(0).max("NAME".len());
            println!("{:widest$}  {:24}  SIZE", "NAME", "TAKEN");
            for one in &machine.snapshots {
                let (taken, size) = (show::moment(one.at), show::Size(one.size));
                println!("{:widest$}  {taken:24}  {size}", one.name);
            }
            println!("{}", machines::SIZES);
        }
        MachineCommand::Back {
            name,
            snapshot,
            keep,
            yes,
        } => {
            let machine = find(&mut client, &name)?;
            let found = machine.snapshots.iter().find(|one| one.name == snapshot);
            let found = found.ok_or_else(|| {
                io::Error::other(format!("{name} has no snapshot called {snapshot}"))
            })?;
            let keep = keep.then(|| machines::snapshot_name(&machine.snapshots));
            if keep.is_none() && !yes {
                println!("{}", show::lost_since(&name, found.at));
                if !agrees("Go back?")? {
                    println!("Nothing changed. With --keep it is kept as it is now, too.");
                    return Ok(());
                }
            }
            let job = MachineJob::Back {
                name: name.clone(),
                snapshot: snapshot.clone(),
                keep: keep.clone(),
            };
            work(&mut client, job)?;
            println!("{name} is as it was at {}.", show::moment(found.at));
            if let Some(keep) = keep {
                println!("As it was until now, it is in the snapshot {keep}.");
            }
        }
        MachineCommand::Copy {
            name,
            second,
            from,
            stop,
        } => {
            let machine = find(&mut client, &name)?;
            check_name(&second).map_err(io::Error::other)?;
            let stop = match &from {
                // Nothing is at work with a snapshot.
                Some(_) => false,
                None => match may_stop(&mut client, &machine, stop)? {
                    Some(stop) => stop,
                    None => {
                        println!("No machine was made.");
                        return Ok(());
                    }
                },
            };
            let job = MachineJob::Copy {
                name,
                from,
                to: second.clone(),
                stop,
            };
            work(&mut client, job)?;
            println!(
                "{second} is there. {}\nA shell in it, which starts it: hidecore shell {second}",
                machines::THE_SAME_IN_BOTH
            );
        }
        MachineCommand::Forget {
            name,
            snapshot,
            yes,
        } => {
            find(&mut client, &name)?;
            if !yes && !agrees(&format!("Delete the snapshot {snapshot} of {name}?"))? {
                println!("Nothing deleted.");
                return Ok(());
            }
            machines::forget(&mut client, &name, &snapshot)?;
            println!("{snapshot} is gone.");
        }
        MachineCommand::Delete { name, yes } => {
            if let Some(computer) = computer(&mut client, &name)? {
                if computer.now.is_some() {
                    let on = format!("{name} is on: hidecore machine stop {name}");
                    return Err(io::Error::other(on));
                }
                if !yes && !sure(&name, 0)? {
                    println!("Nothing deleted.");
                    return Ok(());
                }
                computers::delete(&mut client, &name)?;
                println!("{name} is gone.");
                return Ok(());
            }
            let snapshots = find(&mut client, &name)?.snapshots.len();
            if !yes && !sure(&name, snapshots)? {
                println!("Nothing deleted.");
                return Ok(());
            }
            machines::delete(&mut client, &name)?;
            println!("{name} is gone.");
        }
    }
    Ok(())
}

fn find(client: &mut Client, name: &str) -> io::Result<Machine> {
    let machines = machines::list(client)?;
    let machine = machines.into_iter().find(|machine| machine.name == name);
    if machine.is_none() && computer(client, name)?.is_some() {
        let whole = format!("{name} is a whole computer: hideCore cannot do that with it");
        return Err(io::Error::other(whole));
    }
    machine.ok_or_else(|| io::Error::other(format!("no machine called {name}")))
}

/// The whole computer of that name, if there is one.
fn computer(client: &mut Client, name: &str) -> io::Result<Option<Computer>> {
    let mut all = client.status()?.computers.into_iter();
    Ok(all.find(|computer| computer.name == name))
}

pub fn agrees(question: &str) -> io::Result<bool> {
    print!("{question} [y/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}

/// Whether a machine may be shut down while its files are copied, asked where it has to be.
/// `None`: the user would rather not.
fn may_stop(client: &mut Client, machine: &Machine, stop: bool) -> io::Result<Option<bool>> {
    if machine.clones {
        return Ok(Some(false));
    }
    let measured = machines::measure(client, &machine.name)?;
    println!("{}", machines::takes(&measured));
    let (size, room) = machines::as_it_is(&measured);
    if stop || !machine.running || size > room {
        // Without the room the engine says so before it stops anything.
        return Ok(Some(stop || machine.running));
    }
    println!("{}", machines::HAS_TO_BE_OFF);
    if !io::stdin().is_terminal() {
        return Err(io::Error::other("nobody to ask: with --stop it does so"));
    }
    Ok(agrees("Go on?")?.then_some(true))
}

/// Does it and shows how it goes.
fn work(client: &mut Client, job: MachineJob) -> io::Result<()> {
    let mut line = Line::default();
    let done = machines::work(client, job, |progress| line.show(&progress));
    line.end();
    done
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
    if !yes && !agrees("Go on?")? {
        return Ok(false);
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

fn sure(name: &str, snapshots: usize) -> io::Result<bool> {
    let snapshots = match snapshots {
        0 => String::new(),
        1 => ", its snapshot".to_owned(),
        count => format!(", its {count} snapshots"),
    };
    print!("This deletes {name}{snapshots} and every file in it.\nType its name to go on: ");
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
        println!(
            "This puts a line at the top of {file}:\n\n    {}\n",
            config.line()
        );
        if !agrees("Add it?")? {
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
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        assert!(set(What::Windows, &["on"]).unwrap().windows);
        let shares = set(What::Shares, &["~:ro"]).unwrap().shares.unwrap();
        assert!(shares.len() == 1 && shares[0].read_only);
        assert_eq!(set(What::Shares, &["none"]).unwrap().shares, Some(vec![]));
        assert_eq!(set(What::Shares, &["default"]).unwrap().shares, None);
    }
}
