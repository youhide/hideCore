//! `hidecore`: the command line, a thin client of `hidecored`'s control API.
//!
//! ```text
//! hidecore start      the daemon, as the app's launch agent, and the VM
//! hidecore stop       both, until the next `start`
//! hidecore status
//! hidecore logs [-f] [--vm]
//! hidecore config     edit config.toml
//! hidecore delete     every container, image and volume, and the VM
//! hidecore migrate --from CONTEXT
//!                     images and volumes from another engine
//! hidecore machine create | list | start | stop | delete
//!                     Linux machines
//! hidecore shell NAME [COMMAND…]
//!                     a shell or a program in one
//! hidecore ssh setup  ssh NAME.hidecore, and what goes over it
//! ```

/// `println!` for a reader that may leave, as `hidecore status | head -1` does:
/// it ends the program then, as the system's own commands end.
#[cfg(unix)]
macro_rules! println {
    ($($arg:tt)*) => {
        $crate::print_line(format_args!($($arg)*))
    };
}

#[cfg(unix)]
mod engine;
#[cfg(unix)]
mod machines;
#[cfg(unix)]
mod migrate;
#[cfg(unix)]
mod service;
#[cfg(target_os = "macos")]
mod socket;
#[cfg(unix)]
mod tools;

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

/// On Linux there is no VM (ADR 0028). Each system takes the other's name too.
const CONSOLE: [&str; 2] = if cfg!(target_os = "linux") {
    ["engine", "vm"]
} else {
    ["vm", "engine"]
};

/// What is said of a command, on Linux or where there is a VM.
const fn by_system(linux: &'static str, vm: &'static str) -> &'static str {
    if cfg!(target_os = "linux") { linux } else { vm }
}

#[derive(Subcommand)]
enum Command {
    /// Starts hideCore, and again at every login.
    Start,
    /// Sees to it that terminals and Docker know the hideCore that runs: the end of
    /// a start that did not come to it. The app runs it each time it opens.
    #[command(hide = true)]
    SetUp,
    #[command(about = by_system(
        "Stops hideCore and everything in it, until `hidecore start`",
        "Stops the VM and the daemon, until `hidecore start`",
    ))]
    Stop,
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
    /// Deletes hideCore's data: every container, image, volume and machine. The
    /// configuration stays.
    Delete {
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },
    /// Stops hideCore and takes back what it put into Docker's configuration
    /// and among the user's services, before its program is deleted. Containers,
    /// images and volumes stay.
    #[command(hide = cfg!(not(target_os = "linux")))]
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
    /// Whether /var/run/docker.sock leads to hideCore, for tools that know no Docker
    /// contexts. macOS asks you to allow it. `off` puts back what was there.
    #[cfg(target_os = "macos")]
    DockerSocket { switch: socket::Switch },
    /// Linux machines: systems of their own that see this computer's folders.
    #[cfg(unix)]
    #[command(subcommand)]
    Machine(machines::MachineCommand),
    /// A shell in a Linux machine, or a program: hidecore shell ubuntu make.
    #[cfg(unix)]
    Shell {
        machine: String,
        /// The program and its arguments. The user's shell without one.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Linux machines for `ssh`, `scp`, `git` and editors: ssh ubuntu.hidecore.
    #[cfg(unix)]
    #[command(subcommand)]
    Ssh(machines::SshCommand),
    /// What `ssh` reaches a machine through.
    #[cfg(unix)]
    #[command(hide = true)]
    SshProxy { machine: String },
}

fn main() -> ExitCode {
    let args = Args::parse();
    #[cfg(unix)]
    let result = run(args.command);
    #[cfg(not(unix))]
    let result = later(&args.command);
    match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("hidecore: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(unix)]
fn run(command: Command) -> std::io::Result<ExitCode> {
    let paths = hidecore_core::paths::Paths::current();
    let paths = paths.ok_or_else(|| std::io::Error::other("no home folder"))?;
    let home = paths
        .data_dir
        .parent()
        .expect("the data folder is in the home folder");
    match command {
        Command::Machine(command) => machines::run(command, &paths, home)?,
        Command::Ssh(command) => machines::ssh(command, &paths, home)?,
        Command::SshProxy { machine } => machines::ssh_proxy(machine, &paths)?,
        #[cfg(target_os = "macos")]
        Command::DockerSocket { switch } => socket::run(switch, &paths)?,
        Command::Shell { machine, command } => return machines::shell(machine, command, &paths),
        command => engine::run(command, &paths, home)?,
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(not(unix))]
fn later(_: &Command) -> std::io::Result<ExitCode> {
    Err(std::io::Error::other(
        "runs on macOS and Linux for now: Windows comes in M8",
    ))
}

#[cfg(unix)]
fn print_line(line: std::fmt::Arguments<'_>) {
    use std::io::Write;

    let mut out = std::io::stdout().lock();
    if let Err(error) = writeln!(out, "{line}") {
        end_unread(&error);
    }
}

/// Nobody reads what this program says any more, or it cannot be said.
#[cfg(unix)]
fn end_unread(error: &std::io::Error) -> ! {
    if error.kind() == std::io::ErrorKind::BrokenPipe {
        std::process::exit(0);
    }
    eprintln!("hidecore: writing the output: {error}");
    std::process::exit(1);
}

#[cfg(all(test, unix))]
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
        assert_eq!(help.contains("VM"), !cfg!(target_os = "linux"), "{help}");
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
