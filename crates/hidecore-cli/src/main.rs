//! `hidecore`: the command line, a thin client of `hidecored`'s control API.
//!
//! ```text
//! hidecore start      the daemon, as the app's launch agent, and the VM
//! hidecore stop       both, until the next `start`
//! hidecore restart    both, for what changed in config.toml
//! hidecore status
//! hidecore logs [-f] [--vm]
//! hidecore config     edit config.toml
//! hidecore compact    on Windows: the space back that hideCore's disk no longer needs
//! hidecore delete     every container, image, volume and machine, and the VM
//! hidecore migrate --from CONTEXT
//!                     images and volumes from another engine
//! hidecore machine create | list | start | stop | delete
//!                     Linux machines
//! hidecore volume snapshot | snapshots | back | copy | forget
//!                     a volume as it was before
//! hidecore shell NAME [COMMAND…]
//!                     a shell or a program in one
//! hidecore computers [on | off | pair | remove | use | network | empty | address | new-key]
//!                     your other computers, to build on and to build for
//! hidecore kubernetes on | off | delete | status
//!                     a cluster of one node
//! hidecore device on | off | list | give | take
//!                     serial ports of this computer, for Linux
//! hidecore ssh setup  ssh NAME.hidecore, and what goes over it
//! ```

/// `println!` for a reader that may leave, as `hidecore status | head -1` does:
/// it ends the program then, as the system's own commands end.
macro_rules! println {
    ($($arg:tt)*) => {
        $crate::print_line(format_args!($($arg)*))
    };
}

#[cfg(windows)]
mod compact;
mod computers;
mod devices;
mod engine;
#[cfg(target_os = "linux")]
mod keyring;
mod kubernetes;
mod machines;
mod migrate;
mod service;
#[cfg_attr(windows, path = "tools/windows.rs")]
mod tools;
mod volumes;

use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "hidecore",
    version,
    about = "Docker and Linux machines, light and fast"
)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

/// Only a Mac has a VM of hideCore's (ADR 0028, ADR 0033). Each system takes the other's
/// name too.
const CONSOLE: [&str; 2] = if cfg!(target_os = "macos") {
    ["vm", "engine"]
} else {
    ["engine", "vm"]
};

/// What is said of a command, on Linux and Windows or where there is a VM.
const fn by_system(engine: &'static str, vm: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        vm
    } else {
        engine
    }
}

#[derive(Subcommand)]
enum Command {
    /// Starts hideCore, and again at every login.
    Start {
        /// Only the daemon, as a login does: what sleeps goes on sleeping.
        #[cfg(windows)]
        #[arg(long = "at-login", hide = true)]
        at_login: bool,
    },
    /// Sees to it that terminals and Docker know the hideCore that runs: the end of
    /// a start that did not come to it. The app runs it each time it opens.
    #[command(hide = true)]
    SetUp,
    #[command(about = by_system(
        "Stops hideCore and everything in it, until `hidecore start`",
        "Stops the VM and the daemon, until `hidecore start`",
    ))]
    Stop {
        /// The app too, for an installer that is about to replace both. It ends with 3 where
        /// nothing ran.
        #[cfg(windows)]
        #[arg(long, hide = true)]
        for_update: bool,
    },
    /// Stops hideCore and starts it again, with what `config.toml` holds now. Nothing stops
    /// while something is wrong in that file.
    Restart,
    /// Whether hideCore runs, and what runs in it.
    Status {
        /// Also say what the memory goes to.
        #[arg(long)]
        memory: bool,
    },
    #[command(about = by_system(
        "What hideCore wrote down, or Linux and Docker in it",
        "The daemon's log, or the VM's console",
    ))]
    Logs {
        /// Keep printing what comes.
        #[arg(short, long)]
        follow: bool,
        #[arg(
            long = CONSOLE[0],
            alias = CONSOLE[1],
            help = by_system(
                "What Linux and Docker wrote down, instead of hideCore itself",
                "The VM's console instead of the daemon's log",
            ),
        )]
        console: bool,
    },
    /// Opens `config.toml` in your editor and checks it afterwards.
    Config,
    /// Gives Windows the space back that hideCore's disk no longer needs. Stops what runs
    /// meanwhile.
    #[cfg(windows)]
    Compact {
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
        /// Where the disk is copied to before. Without it, where there is room.
        #[arg(long, value_name = "FOLDER", conflicts_with = "no_copy")]
        copy_to: Option<std::path::PathBuf>,
        /// Go on without a copy of the disk.
        #[arg(long)]
        no_copy: bool,
    },
    /// Deletes hideCore's data: every container, image, volume and machine, with their
    /// snapshots. The configuration stays.
    Delete {
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },
    /// Stops hideCore and takes back what it put into Docker's configuration
    /// and among the user's services, before its program is deleted. Containers,
    /// images and volumes stay.
    #[command(hide = cfg!(target_os = "macos"))]
    Leave,
    /// Copies images and volumes from another Docker engine. That engine
    /// keeps everything, and nothing already in hideCore is overwritten.
    Migrate {
        /// The name of its Docker context: `docker context ls` lists them.
        #[arg(long, value_name = "CONTEXT")]
        from: String,
        /// Say what would be copied, and copy nothing.
        #[arg(long)]
        dry_run: bool,
        /// Copy the volumes Docker named itself, too.
        #[arg(long)]
        anonymous_volumes: bool,
    },
    /// Linux machines: systems of their own that see this computer's folders.
    #[command(subcommand)]
    Machine(machines::MachineCommand),
    /// Docker's volumes as they were before: snapshots, going back to one, and copies.
    #[command(subcommand)]
    Volume(volumes::VolumeCommand),
    /// A shell in a Linux machine, or a program: hidecore shell ubuntu make.
    Shell {
        /// As the machine's root instead of its user. Goes before the machine's name.
        #[arg(long)]
        root: bool,
        machine: String,
        /// The program and its arguments. A shell without one.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Your other computers: build on them, or for them. Without a word, how it is.
    Computers {
        #[command(subcommand)]
        command: Option<computers::ComputersCommand>,
    },
    /// A Kubernetes cluster of one node, on hideCore's Docker.
    #[command(subcommand)]
    Kubernetes(kubernetes::KubernetesCommand),
    /// Serial ports of this computer, for Linux.
    #[command(subcommand, hide = cfg!(not(target_os = "macos")))]
    Device(devices::DeviceCommand),
    /// Linux machines for `ssh`, `scp`, `git` and editors: ssh ubuntu.hidecore.
    #[command(subcommand)]
    Ssh(machines::SshCommand),
    /// What `ssh` reaches a machine through.
    #[command(hide = true)]
    SshProxy { machine: String },
}

fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    if let Some(code) = keyring::answer() {
        return code;
    }
    let args = Args::parse();
    match run(args.command) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("hidecore: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> std::io::Result<ExitCode> {
    let paths = hidecore_core::paths::Paths::current();
    let paths = paths.ok_or_else(|| std::io::Error::other("no home folder"))?;
    let home = paths
        .data_dir
        .parent()
        .expect("the data folder is in the home folder");
    match command {
        Command::Machine(command) => machines::run(command, &paths, home)?,
        Command::Volume(command) => volumes::run(command, &paths)?,
        Command::Computers { command } => computers::run(command, &paths)?,
        Command::Kubernetes(command) => kubernetes::run(command, &paths)?,
        Command::Device(command) => devices::run(command, &paths)?,
        Command::Ssh(command) => machines::ssh(command, &paths, home)?,
        Command::SshProxy { machine } => machines::ssh_proxy(machine, &paths)?,
        Command::Shell {
            root,
            machine,
            command,
        } => return machines::shell(machine, root, command, &paths),
        command => engine::run(command, &paths, home)?,
    }
    Ok(ExitCode::SUCCESS)
}

fn print_line(line: std::fmt::Arguments<'_>) {
    use std::io::Write;

    let mut out = std::io::stdout().lock();
    if let Err(error) = writeln!(out, "{line}") {
        end_unread(&error);
    }
}

/// Nobody reads what this program says any more, or it cannot be said.
fn end_unread(error: &std::io::Error) -> ! {
    if error.kind() == std::io::ErrorKind::BrokenPipe {
        std::process::exit(0);
    }
    eprintln!("hidecore: writing the output: {error}");
    std::process::exit(1);
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    /// The help of a command and of all in it.
    fn help(command: &mut clap::Command) -> String {
        let mut text = command.render_long_help().to_string();
        for inner in command.get_subcommands_mut() {
            text += &help(inner);
        }
        text
    }

    #[test]
    fn the_help_speaks_of_a_vm_only_where_there_is_one() {
        let help = help(&mut Args::command());
        assert_eq!(help.contains("VM"), cfg!(target_os = "macos"), "{help}");
    }

    /// Where it can do nothing, nobody is told of it.
    #[test]
    fn devices_are_in_the_help_only_on_a_mac() {
        let help = Args::command().render_help().to_string();
        assert_eq!(help.contains("Serial ports"), cfg!(target_os = "macos"));
    }

    #[test]
    fn a_shell_for_root() {
        let parse = |words: &[&str]| {
            let words = ["hidecore", "shell"].iter().chain(words);
            match Args::parse_from(words).command {
                Command::Shell { root, command, .. } => (root, command.join(" ")),
                _ => panic!("no shell"),
            }
        };
        assert_eq!(parse(&["dev"]), (false, String::new()));
        assert_eq!(parse(&["--root", "dev"]), (true, String::new()));
        assert_eq!(parse(&["--root", "dev", "id"]), (true, "id".to_owned()));
        // What follows the program is the program's.
        let own = parse(&["dev", "podman", "--root", "x"]);
        assert_eq!(own, (false, "podman --root x".to_owned()));
    }

    #[test]
    fn each_system_takes_the_words_of_the_other() {
        for word in ["--vm", "--engine"] {
            let args = Args::parse_from(["hidecore", "logs", word]);
            assert!(matches!(args.command, Command::Logs { console: true, .. }));
        }
        for word in ["commands", "mac-commands"] {
            let words = ["hidecore", "machine", "set", "dev", word, "on"];
            let Command::Machine(machines::MachineCommand::Set { what, .. }) =
                Args::parse_from(words).command
            else {
                panic!("not a set");
            };
            assert!(what == machines::What::Commands);
        }
    }
}
