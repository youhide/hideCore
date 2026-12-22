//! `hidecored`: hideCore's per-user daemon (ADR 0006). It owns the engine
//! host and serves the Docker socket and the control socket; the VM starts
//! when something needs it (ADR 0010).
//!
//! ```text
//! hidecored --guest guest/out/x86_64
//! ```
//!
//! In the app, the guest image comes from the bundle's resources.

macro_rules! log {
    ($($arg:tt)*) => { eprintln!("hidecored: {}", format_args!($($arg)*)) };
}

// The engine, the proxy and the control API are the same on every Unix; only
// macOS has a backend until Linux's (M7).
#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod agent;
// Nothing asks for it yet: how it comes to be trusted on a Mac is still to be written.
#[cfg(unix)]
#[allow(dead_code)]
mod authority;
#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod commands;
#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod control;
#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod docker;
#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod engine;
#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod files;
#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod https;
#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod limits;
#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod machines;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod ports;
#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod ssh;
#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod web;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;

#[derive(Parser)]
#[command(name = "hidecored", version, about = "hideCore's per-user daemon")]
struct Args {
    /// The guest image: a folder with `kernel` and `base.img`. Defaults to
    /// the app bundle's.
    #[arg(long)]
    guest: Option<PathBuf>,
}

fn main() -> ExitCode {
    // Started by the daemon itself, to become a command that a machine asked for.
    #[cfg(unix)]
    if let Err(error) = hidecore_session::own::enter() {
        eprintln!("hidecored: {error}");
        return ExitCode::from(126);
    }
    let args = Args::parse();
    #[cfg(target_os = "macos")]
    {
        let runtime = match tokio::runtime::Runtime::new() {
            Ok(runtime) => runtime,
            Err(error) => {
                log!("{error}");
                return ExitCode::FAILURE;
            }
        };
        match runtime.block_on(run::run(args)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                log!("{error}");
                ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = args;
        log!("the daemon runs on macOS for now: Linux comes in M7, Windows in M8");
        ExitCode::FAILURE
    }
}

#[cfg(target_os = "macos")]
mod run {
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use hidecore_core::config::Config;
    use hidecore_core::data;
    use hidecore_core::machine::Share;
    use hidecore_core::model::Https;
    use hidecore_core::paths::Paths;
    use tokio::net::UnixListener;
    use tokio::signal::unix::{SignalKind, signal};
    use tokio::sync::Notify;

    use crate::commands::Commands;
    use crate::engine::Engine;
    use crate::machines::ForMachines;
    use crate::macos::VzBackend;
    use crate::ssh::Ssh;
    use crate::{Args, commands, control, docker, files, https, limits, machines, ports, ssh, web};

    pub async fn run(args: Args) -> io::Result<()> {
        let paths = Paths::current().ok_or_else(|| io::Error::other("no home folder"))?;
        paths.check_sockets().map_err(io::Error::other)?;
        let (config, text) =
            Config::load_with_text(&paths.config_file).map_err(io::Error::other)?;
        let guest = match args.guest {
            Some(guest) => guest,
            None => bundled_guest()?,
        };
        private_dir(&paths.data_dir)?;
        private_dir(&paths.run_dir)?;
        // An older hideCore must not touch what a newer one changed (ADR 0022).
        data::claim(&paths.data_dir)?;
        log_to_file(&paths.data_dir.join("logs").join("hidecored.log"))?;

        if let Err(error) = limits::raise() {
            log!("the limit on open files: {error}");
        }

        let host = hidecore_platform::detect();
        let engine = Engine::new(VzBackend::new(&config, &paths, &guest, host.memory)?);
        let _ = engine.config.set(text);
        let commands = Commands::load(paths.data_dir.join("commands.json"));
        let _ = engine.commands.set(commands);
        let docker_socket = bind(&paths.docker_socket)?;
        let docker_watch_socket = bind(&paths.docker_watch_socket)?;
        let control_socket = bind(&paths.control_socket)?;
        log!(
            "ready: Docker on {}, control on {}",
            paths.docker_socket.display(),
            paths.control_socket.display()
        );
        tokio::spawn(docker::serve(docker_socket, engine.clone()));
        tokio::spawn(docker::watch(docker_watch_socket, engine.clone()));
        let quit = Arc::new(Notify::new());
        let shares = config.machines.shares.iter().map(|share| {
            let share = Share::parse(share);
            Share {
                path: paths.expand(&share.path).to_string_lossy().into_owned(),
                ..share
            }
        });
        let for_machines = Arc::new(ForMachines {
            shares: shares.collect(),
            // Under both names, where the user keeps it behind a link.
            hidden: [paths.data_dir.clone(), paths.data_dir.canonicalize()?]
                .map(|path| path.to_string_lossy().into_owned())
                .into(),
            ssh: Some(Ssh::beside_this_program(paths.data_dir.join("ssh"))?),
        });
        tokio::spawn(control::serve(
            control_socket,
            engine.clone(),
            quit.clone(),
            for_machines.clone(),
        ));
        tokio::spawn(machines::remember(
            engine.clone(),
            paths.data_dir.join("machines.json"),
        ));
        tokio::spawn(commands::answer(engine.clone(), for_machines.clone()));
        tokio::spawn(ssh::keep(engine.clone(), for_machines.clone()));
        let web = config
            .domains
            .enabled
            .then(|| web::start(&engine, config.domains.port))
            .flatten();
        if let (Some(web), Some(own)) = (&web, &config.domains.https) {
            let started = https::load(&paths.expand(&own.certificate), &paths.expand(&own.key))
                .and_then(|tls| https::start(&engine, web, tls, own.port));
            let _ = engine.https.set(match started {
                Ok(port) => Https::On { port },
                Err(error) => {
                    log!("names over HTTPS: {error}");
                    Https::Failed {
                        why: error.to_string(),
                    }
                }
            });
        }
        tokio::spawn(ports::forward(engine.clone(), web, for_machines));
        tokio::spawn(files::forward(engine.clone()));
        tokio::spawn(engine.clone().watch_idle(config.idle.clone()));
        tokio::spawn(machines::watch_idle(
            engine.clone(),
            config.idle.after,
            config.machines.sleep,
        ));

        let mut term = signal(SignalKind::terminate())?;
        let mut interrupt = signal(SignalKind::interrupt())?;
        tokio::select! {
            _ = term.recv() => {}
            _ = interrupt.recv() => {}
            () = quit.notified() => {}
        }
        log!("stopping");
        let stopped = engine.stop().await;
        let _ = std::fs::remove_file(&paths.docker_socket);
        let _ = std::fs::remove_file(&paths.docker_watch_socket);
        let _ = std::fs::remove_file(&paths.control_socket);
        stopped
    }

    /// This processor's in `Contents/Resources/guest` of the app bundle the
    /// daemon runs from: a release has one for each.
    fn bundled_guest() -> io::Result<PathBuf> {
        let exe = std::env::current_exe()?;
        let guest = exe
            .parent()
            .and_then(Path::parent)
            .map(|contents| {
                contents
                    .join("Resources/guest")
                    .join(std::env::consts::ARCH)
            })
            .filter(|guest| guest.is_dir())
            .ok_or_else(|| {
                io::Error::other("not in the app bundle: say where the guest is with --guest")
            })?;
        Ok(guest)
    }

    /// Under launchd there is no terminal: the log goes to a file, which
    /// `hidecore logs` shows.
    fn log_to_file(path: &Path) -> io::Result<()> {
        if rustix::termios::isatty(std::io::stderr()) {
            return Ok(());
        }
        std::fs::create_dir_all(path.parent().expect("the logs' folder"))?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        rustix::stdio::dup2_stderr(&file)?;
        Ok(())
    }

    /// Makes a folder only the user can enter.
    fn private_dir(path: &Path) -> io::Result<()> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
    }

    /// Binds a socket, replacing a stale one but never a live one: that is
    /// another daemon.
    fn bind(path: &Path) -> io::Result<UnixListener> {
        if std::os::unix::net::UnixStream::connect(path).is_ok() {
            return Err(io::Error::other(format!(
                "{} answers: another hidecored is running",
                path.display()
            )));
        }
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }
}
