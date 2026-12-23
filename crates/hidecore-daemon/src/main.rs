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

// The engine, the proxy and the control API are the same on both; each has a
// backend of its own.
#[cfg(unix)]
mod agent;
#[cfg(unix)]
mod commands;
#[cfg(unix)]
mod control;
#[cfg(unix)]
mod docker;
#[cfg(unix)]
mod engine;
#[cfg(unix)]
mod files;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod host;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod host;
#[cfg(unix)]
mod https;
#[cfg(unix)]
mod limits;
#[cfg(target_os = "linux")]
mod login;
#[cfg(unix)]
mod machines;
#[cfg(unix)]
mod ports;
#[cfg(unix)]
mod returns;
#[cfg(unix)]
mod ssh;
#[cfg(unix)]
mod web;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;

#[derive(Parser)]
#[command(name = "hidecored", version, about = "hideCore's per-user daemon")]
struct Args {
    /// The guest image: a folder with `kernel` and `base.img`; on Linux with
    /// `hidecore-guest` and `base.tar.gz`. Defaults to the app's own.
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
    #[cfg(unix)]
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
    #[cfg(not(unix))]
    {
        let _ = args;
        log!("the daemon runs on macOS and Linux for now: Windows comes in M8");
        ExitCode::FAILURE
    }
}

#[cfg(unix)]
mod run {
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use hidecore_core::config::Config;
    use hidecore_core::data;
    use hidecore_core::login;
    use hidecore_core::machine::Share;
    use hidecore_core::model::Https;
    use hidecore_core::paths::Paths;
    use tokio::net::UnixListener;
    use tokio::signal::unix::{SignalKind, signal};
    use tokio::sync::Notify;

    use crate::commands::Commands;
    use crate::engine::Engine;
    use crate::host::Host;
    use crate::machines::ForMachines;
    use crate::ssh::Ssh;
    use crate::{
        Args, commands, control, docker, files, https, limits, machines, ports, returns, ssh, web,
    };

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
        // Of a login, when nobody asked for it since (ADR 0035).
        #[cfg(target_os = "macos")]
        let at_login = by_launchd() && !login::is_asked(&paths.run_dir);
        #[cfg(target_os = "macos")]
        if at_login && !config.app.login {
            return Ok(());
        }
        login::ask(&paths.run_dir)?;
        // An older hideCore must not touch what a newer one changed (ADR 0022).
        data::claim(&paths.data_dir)?;
        log_to_file(&paths.data_dir.join("logs").join("hidecored.log"))?;

        if let Err(error) = limits::raise() {
            log!("the limit on open files: {error}");
        }

        let host = hidecore_platform::detect();
        let engine = Engine::new(Host::new(&config, &paths, &guest, host.memory)?);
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
        tokio::spawn(returns::keep(
            engine.clone(),
            paths.data_dir.join("returns"),
        ));
        #[cfg(target_os = "linux")]
        crate::login::follow(paths.clone());
        #[cfg(target_os = "macos")]
        if at_login && config.app.menu_bar {
            std::thread::spawn(open_the_app);
        }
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
        // On Linux the containers mount the folders themselves, whose events the
        // kernel raises.
        if cfg!(target_os = "macos") {
            tokio::spawn(files::forward(engine.clone()));
        }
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
        login::forget(&paths.run_dir);
        stopped
    }

    /// This processor's in `Contents/Resources/guest` of the app bundle the
    /// daemon runs from: a release has one for each. On Linux it is `guest` in
    /// the app's folder.
    fn bundled_guest() -> io::Result<PathBuf> {
        let exe = std::env::current_exe()?;
        let guest = exe
            .parent()
            .and_then(Path::parent)
            .map(|app| {
                if cfg!(target_os = "macos") {
                    app.join("Resources/guest").join(std::env::consts::ARCH)
                } else {
                    app.join("guest")
                }
            })
            .filter(|guest| guest.is_dir())
            .ok_or_else(|| {
                io::Error::other("not in the app: say where the guest is with --guest")
            })?;
        Ok(guest)
    }

    /// Whether launchd started this, as the app's agent.
    #[cfg(target_os = "macos")]
    fn by_launchd() -> bool {
        const AGENT: &str = "io.github.youhide.hidecore.daemon";
        std::env::var_os("XPC_SERVICE_NAME").is_some_and(|name| name == AGENT)
    }

    /// Opens the app at login, for its item in the menu bar: without its window, and
    /// behind what the user has in front.
    #[cfg(target_os = "macos")]
    fn open_the_app() {
        use std::process::{Command, Stdio};

        // One that macOS brought back would show its window.
        let user = rustix::process::getuid().as_raw().to_string();
        let open = Command::new("/usr/bin/pgrep")
            .args(["-q", "-x", "-U", &user, "hidecore-ui"])
            .status();
        if open.is_ok_and(|status| status.success()) {
            return;
        }
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let app = exe.ancestors().nth(3);
        let Some(app) = app.filter(|app| app.extension().is_some_and(|end| end == "app")) else {
            return;
        };
        let opened = Command::new("/usr/bin/open")
            .args(["-g", "-j"])
            .arg(app)
            .args(["--args", hidecore_core::autostart::AT_LOGIN])
            .stdin(Stdio::null())
            .status();
        match opened {
            Ok(status) if status.success() => {}
            Ok(status) => log!("the app did not open at login: {status}"),
            Err(error) => log!("the app did not open at login: {error}"),
        }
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

    /// On Linux files with the set-user bit in there may be the user's, made by who is
    /// in a container or a machine: nobody else on the computer may reach them.
    #[test]
    fn nobody_else_enters_the_data_folder() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join(".hidecore");
        let mode = || folder.metadata().unwrap().permissions().mode() & 0o777;
        private_dir(&folder).unwrap();
        assert_eq!(mode(), 0o700);
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        private_dir(&folder).unwrap();
        assert_eq!(mode(), 0o700);
    }
}
