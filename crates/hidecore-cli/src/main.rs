//! `hidecore`: the command line, a thin client of `hidecored`'s control API.
//!
//! ```text
//! hidecore start      the daemon, as the app's launch agent, and the VM
//! hidecore stop       both, until the next `start`
//! hidecore status
//! hidecore logs [-f] [--vm]
//! hidecore config     edit config.toml
//! hidecore delete     every container, image and volume, and the VM
//! hidecore migrate --from orbstack | docker-desktop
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
mod machines;
#[cfg(target_os = "macos")]
mod migrate;
#[cfg(target_os = "macos")]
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

#[derive(Subcommand)]
enum Command {
    /// Starts hideCore, and again at every login.
    Start,
    /// Stops the VM and the daemon, until `hidecore start`.
    Stop,
    /// Whether hideCore runs, and what runs in it.
    Status {
        /// Also say what the VM's memory goes to.
        #[arg(long)]
        memory: bool,
    },
    /// The daemon's log, or the VM's console.
    Logs {
        /// Keep printing what comes.
        #[arg(short, long)]
        follow: bool,
        /// The VM's console instead of the daemon's log.
        #[arg(long)]
        vm: bool,
    },
    /// Opens `config.toml` in your editor and checks it afterwards.
    Config,
    /// Deletes hideCore's data: every container, image and volume, and the
    /// VM's disk. The configuration stays.
    Delete {
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },
    /// Copies images and volumes from another Docker engine. That engine
    /// keeps everything, and nothing already in hideCore is overwritten.
    Migrate {
        /// orbstack, docker-desktop, or the name of a Docker context.
        #[arg(long, value_name = "ENGINE")]
        from: String,
        /// Say what would be copied, and copy nothing.
        #[arg(long)]
        dry_run: bool,
        /// Copy the volumes Docker named itself, too.
        #[arg(long)]
        anonymous_volumes: bool,
    },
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
        Command::Shell { machine, command } => return machines::shell(machine, command, &paths),
        #[cfg(target_os = "macos")]
        command => macos::run(command, &paths, home)?,
        #[cfg(not(target_os = "macos"))]
        command => return later(&command),
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(not(target_os = "macos"))]
fn later(_: &Command) -> std::io::Result<ExitCode> {
    Err(std::io::Error::other(
        "runs on macOS for now: Linux comes in M7, Windows in M8",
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

#[cfg(target_os = "macos")]
mod macos {
    use std::fs;
    use std::io::{self, BufRead, Read, Seek, Write};
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    use hidecore_platform::macos::agent::{self, AgentStatus};

    use hidecore_client::control::Client;
    use hidecore_core::config::Config;
    use hidecore_core::data;
    use hidecore_core::model::{EngineState, EnvironmentKind, Https};
    use hidecore_core::paths::Paths;
    use hidecore_core::protocol::{ClientMessage, ServerMessage};

    use hidecore_client::activity;
    use hidecore_client::context;
    use hidecore_client::migrate::{Side, find_source};
    use hidecore_client::show::Size;

    use crate::{Command, migrate, tools};

    pub fn run(command: Command, paths: &Paths, home: &Path) -> io::Result<()> {
        match command {
            Command::Start => start(paths, home),
            Command::Stop => stop(paths),
            Command::Status { memory } => status(paths, home, memory),
            Command::Logs { follow, vm } => logs(paths, follow, vm),
            Command::Config => config(paths),
            Command::Delete { yes } => delete(paths, home, yes),
            Command::Migrate {
                from,
                dry_run,
                anonymous_volumes,
            } => {
                let (name, socket) = find_source(&from, &context::docker_config(home), home)?;
                let source = Side::connect(&name, &socket)?;
                let target = Side::connect("hideCore", &paths.docker_socket)?;
                migrate::run(&source, &target, dry_run, anonymous_volumes)
            }
            Command::Machine(_)
            | Command::Shell { .. }
            | Command::Ssh(_)
            | Command::SshProxy { .. } => unreachable!("run before"),
        }
    }

    fn daemon_log(paths: &Paths) -> PathBuf {
        paths.data_dir.join("logs").join("hidecored.log")
    }

    fn start(paths: &Paths, home: &Path) -> io::Result<()> {
        let begun = Instant::now();
        let bundle = bundle()?;
        if !bundle.join("Info.plist").is_file() {
            return Err(io::Error::other(
                "not in hideCore.app: run the app's own hidecore \
                 (scripts/bundle.sh builds one), or run hidecored yourself",
            ));
        }
        // The daemon would say so only in its log.
        data::check(&paths.data_dir)?;
        // A daemon that answers as this version is left running.
        if !Client::is_current(&paths.control_socket) {
            if has_agent()? {
                register(paths)?;
            } else {
                run_daemon(paths, &bundle)?;
            }
        }
        let mut client = Client::wait(&paths.control_socket, Duration::from_secs(30))?;
        client.ask(&ClientMessage::Start)?;
        let docker_config = context::docker_config(home);
        context::install(&docker_config, &paths.docker_socket)?;
        let offered = tools::offer(
            &bundle.join("Resources/docker"),
            &docker_config,
            &paths.data_dir,
            std::env::var_os("PATH").as_deref(),
        )?;
        println!(
            "hideCore is running ({:.1} s).",
            begun.elapsed().as_secs_f64()
        );
        for plugin in &offered.plugins {
            println!(
                "`docker {}` now comes with hideCore.",
                &plugin["docker-".len()..]
            );
        }
        if let Some(bin) = &offered.add_to_path {
            println!(
                "No docker command on this Mac: add {} to your PATH for hideCore's.",
                bin.display()
            );
        }
        if !context::is_current(&docker_config) {
            println!("Docker uses it after: docker context use {}", context::NAME);
        }
        Ok(())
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
        register_once()?;
        match Client::wait(&paths.control_socket, REFUSED_AFTER) {
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                unregister(paths)?;
                register_once()
            }
            answer => answer.map(drop),
        }
    }

    /// Longer than launchd takes to try again. A daemon answers within a
    /// second of its start; one that is slower than this on a busy Mac is
    /// started again, and loses nothing.
    const REFUSED_AFTER: Duration = Duration::from_secs(15);

    fn register_once() -> io::Result<()> {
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

    /// Waits for an unregistered daemon to exit: launchd only signals it,
    /// and it powers the VM off first.
    fn wait_until_gone(paths: &Paths) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(40);
        while Client::connect(&paths.control_socket)?.is_some() {
            if Instant::now() >= deadline {
                return Err(io::Error::other("the daemon is still stopping"));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    /// Runs the daemon of an app without an agent: a local build, which has
    /// no signature that lasts (ADR 0013). It outlives this program and its
    /// terminal, and ends with the login.
    fn run_daemon(paths: &Paths, bundle: &Path) -> io::Result<()> {
        // One of another version.
        quit_daemon(paths)?;
        std::process::Command::new(bundle.join("MacOS/hidecored"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .current_dir("/")
            .process_group(0)
            .spawn()
            .map(drop)
    }

    /// Ends a daemon that launchd does not run. `false` where none runs.
    fn quit_daemon(paths: &Paths) -> io::Result<bool> {
        let Some(mut client) = Client::connect(&paths.control_socket)? else {
            return Ok(false);
        };
        client.ask(&ClientMessage::Quit)?;
        wait_until_gone(paths)?;
        Ok(true)
    }

    /// Whether the hideCore.app of this `hidecore` has a launch agent.
    fn has_agent() -> io::Result<bool> {
        Ok(bundle()?
            .join("Library/LaunchAgents")
            .join(agent::AGENT_PLIST)
            .is_file())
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

    /// The user turned hideCore off in Login Items, or has yet to allow it.
    fn needs_approval() -> io::Error {
        agent::open_login_items();
        io::Error::other(
            "allow hideCore in System Settings, General, Login Items, then start it again",
        )
    }

    fn stop(paths: &Paths) -> io::Result<()> {
        if agent::status() == AgentStatus::Enabled {
            unregister(paths)?;
            println!("hideCore stopped.");
        } else if quit_daemon(paths)? {
            println!("hideCore stopped.");
        } else {
            println!("hideCore is not running.");
        }
        Ok(())
    }

    fn status(paths: &Paths, home: &Path, memory: bool) -> io::Result<()> {
        let Some(mut client) = Client::connect(&paths.control_socket)? else {
            if agent::status() == AgentStatus::Enabled {
                println!("hideCore is starting, or failing to: see `hidecore logs`.");
            } else {
                println!("hideCore is stopped.");
            }
            return Ok(());
        };
        let ServerMessage::Status(status) = client.ask(&ClientMessage::Status)? else {
            return Err(io::Error::other("the daemon answered something else"));
        };
        let state = match status.state {
            EngineState::Stopped => "running; the VM starts when Docker is used",
            EngineState::Starting => "running; the VM is starting",
            EngineState::Running => "running",
            EngineState::Frozen => "running; the VM is paused until it is used",
            EngineState::Stopping => "running; the VM is stopping",
        };
        println!("hideCore is {state}.");
        if let Some(vm) = status.vm {
            println!("The VM takes {} of memory.", Size(vm.memory));
        }
        if memory
            && let ServerMessage::Costs(costs) = client.ask(&ClientMessage::Costs)?
            && let Some(inside) = &costs.inside
        {
            for (part, bytes) in activity::parts(inside, costs.vm.map(|vm| vm.memory)) {
                let (size, about) = (Size(bytes).to_string(), part.about());
                println!("  {:16}{size:>8}  {about}", part.name());
            }
        }
        match &status.https {
            Some(Https::On { port }) => {
                println!("The names answer over HTTPS too, on port {port}.");
            }
            Some(Https::Failed { why }) => println!("The names do not answer over HTTPS: {why}"),
            None => {}
        }
        for environment in &status.environments {
            let kind = match &environment.kind {
                EnvironmentKind::Docker => "Docker".to_owned(),
                EnvironmentKind::Machine { distro } => format!("machine ({distro})"),
            };
            println!(
                "  {}: {kind}, {}",
                environment.name,
                if environment.running {
                    "running"
                } else {
                    "stopped"
                }
            );
        }
        let docker_config = context::docker_config(home);
        println!("Docker socket: {}", paths.docker_socket.display());
        println!(
            "Docker context: {}{}",
            context::NAME,
            if context::is_current(&docker_config) {
                " (in use)"
            } else {
                " (not in use: docker context use hidecore)"
            }
        );
        Ok(())
    }

    fn logs(paths: &Paths, follow: bool, vm: bool) -> io::Result<()> {
        let path = if vm {
            paths.data_dir.join("logs").join("console.log")
        } else {
            daemon_log(paths)
        };
        let mut file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                println!("No log yet: {} does not exist.", path.display());
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let mut out = io::stdout().lock();
        let written = io::copy(&mut file, &mut out).and_then(|_| out.flush());
        written.unwrap_or_else(|error| crate::end_unread(&error));
        if !follow {
            return Ok(());
        }
        loop {
            std::thread::sleep(Duration::from_millis(200));
            // A new boot starts the console log over.
            let length = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
            if length < file.stream_position()? {
                file.rewind()?;
            }
            let mut buffer = Vec::new();
            file.read_to_end(&mut buffer)?;
            let written = out.write_all(&buffer).and_then(|()| out.flush());
            written.unwrap_or_else(|error| crate::end_unread(&error));
        }
    }

    fn config(paths: &Paths) -> io::Result<()> {
        let file = &paths.config_file;
        if !file.exists() {
            fs::create_dir_all(file.parent().expect("the configuration's folder"))?;
            fs::write(
                file,
                "# hideCore's configuration. Every setting has a default, so this file\n\
                 # holds only what you change: see docs/ARCHITECTURE.md for the settings.\n",
            )?;
        }
        let editor = std::env::var("VISUAL")
            .or_else(|_| std::env::var("EDITOR"))
            .ok()
            .filter(|editor| !editor.trim().is_empty());
        let status = match editor {
            // Through the shell, since editors are often set as `code --wait`.
            Some(editor) => std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(format!("{editor} \"$1\""))
                .arg("sh")
                .arg(file)
                .status()?,
            None => std::process::Command::new("open")
                .args(["-W", "-t"])
                .arg(file)
                .status()?,
        };
        if !status.success() {
            return Err(io::Error::other("the editor failed"));
        }
        match Config::load(file) {
            Ok(_) => {
                println!("{} is valid.", file.display());
                println!("It applies at the next start: hidecore stop && hidecore start");
                Ok(())
            }
            Err(error) => Err(io::Error::other(error.to_string())),
        }
    }

    fn delete(paths: &Paths, home: &Path, yes: bool) -> io::Result<()> {
        if !yes {
            print!(
                "This deletes every container, image and volume in hideCore, in {}.\n\
                 Type `delete` to go on: ",
                paths.data_dir.display()
            );
            io::stdout().flush()?;
            let mut answer = String::new();
            io::stdin().lock().read_line(&mut answer)?;
            if answer.trim() != "delete" {
                println!("Nothing deleted.");
                return Ok(());
            }
        }
        if agent::status() == AgentStatus::Enabled {
            unregister(paths)?;
        } else {
            quit_daemon(paths)?;
        }
        let docker_config = context::docker_config(home);
        // Docker fails on a context that is gone.
        if context::current(&docker_config).as_deref() == Some(context::NAME) {
            context::switch_to(&docker_config, None)?;
        }
        context::remove(&docker_config)?;
        tools::withdraw(&docker_config, &paths.data_dir)?;
        match fs::remove_dir_all(&paths.data_dir) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        println!("hideCore's data is gone. `hidecore start` begins anew.");
        Ok(())
    }
}
