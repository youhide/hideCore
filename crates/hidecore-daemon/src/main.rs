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
    ($($arg:tt)*) => { hidecore_platform::log::line(format_args!($($arg)*)) };
}

mod agent;
mod api;
mod cluster;
mod commands;
mod compact;
mod computers;
mod control;
#[cfg(target_os = "linux")]
mod desktop;
mod docker;
mod engine;
mod files;
// Where the engine runs: the one thing that each system has of its own.
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod host;
mod https;
mod kubernetes;
#[cfg(not(target_os = "macos"))]
mod login;
mod machines;
mod os;
mod peers;
mod ports;
mod returns;
#[cfg(target_os = "macos")]
mod screen;
mod ssh;
mod trust;
mod unshared;
mod usb;
mod volumes;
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
    if let Err(error) = os::begin() {
        eprintln!("hidecored: {error}");
        return ExitCode::from(126);
    }
    hidecore_platform::log::begin("hidecored");
    let args = Args::parse();
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            log!("{error}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run::run(args)) {
        Ok(code) => code,
        Err(error) => {
            log!("{error}");
            ExitCode::FAILURE
        }
    }
}

mod run {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;
    use std::sync::Arc;

    use hidecore_client::{config, context, logins, migrate};
    use hidecore_core::config::WRONG_EXIT;
    use hidecore_core::data;
    use hidecore_core::login;
    use hidecore_core::machine::Share;
    use hidecore_core::model::Https;
    use hidecore_core::paths::Paths;
    use hidecore_core::room;
    #[cfg(target_os = "linux")]
    use hidecore_core::service::Manager;
    use hidecore_platform::files::private_folder;
    use hidecore_platform::ipc::{self, Listener};
    use hidecore_platform::log;
    use tokio::sync::Notify;

    use crate::api::Reads;
    use crate::commands::Commands;
    use crate::compact::{self, Kept};
    use crate::computers::Computers;
    use crate::engine::Engine;
    use crate::host::Host;
    use crate::kubernetes::{self, Here};
    use crate::machines::ForMachines;
    use crate::peers::{self, EngineSize, Peers, System};
    use crate::ssh::Ssh;
    use crate::unshared::{self, Rule};
    use crate::{
        Args, commands, control, docker, files, https, machines, os, ports, returns, ssh, trust,
        usb, web,
    };

    pub async fn run(args: Args) -> io::Result<ExitCode> {
        let paths = Paths::current().ok_or_else(|| io::Error::other("no home folder"))?;
        paths.check_sockets().map_err(io::Error::other)?;
        let (config, text) = match config::check(&paths) {
            Ok(read) => read,
            Err(wrong) => return Ok(give_up(&paths, &wrong)),
        };
        let guest = match args.guest {
            Some(guest) => guest,
            None => bundled_guest()?,
        };
        // On Linux files with the set-user bit in there may be the user's, made by who is in
        // a container or a machine: nobody else on the computer may reach them.
        private_folder(&paths.data_dir)?;
        private_folder(&paths.run_dir)?;
        // Of a login, when nobody asked for it since (ADR 0035).
        #[cfg(target_os = "macos")]
        let at_login = by_launchd() && !login::is_asked(&paths.run_dir);
        #[cfg(target_os = "macos")]
        if at_login && !config.app.login {
            return Ok(ExitCode::SUCCESS);
        }
        login::ask(&paths.run_dir)?;
        // An older hideCore must not touch what a newer one changed (ADR 0022).
        data::claim(&paths.data_dir)?;
        log::to_file(&paths.daemon_log())?;
        if let Some(passed_over) = &config.passed_over {
            log!("{passed_over}");
        }

        os::prepare();

        let host = hidecore_platform::detect();
        let place = Host::new(&config, &paths, &guest, host.memory)?;
        let engine = Engine::new(place);
        *engine.config.lock().expect("never poisoned") = Some(text);
        engine.note_kubernetes(|now| now.wanted = config.kubernetes.enabled);
        if config.certificates.from_computer {
            let _ = engine.trust.set(trust::look(paths.expand("~")));
        }
        if cfg!(unix) {
            let _ = engine.computers.set(Computers::find(paths.clone()).await);
        }
        let commands = Commands::load(paths.data_dir.join("commands.json"));
        let _ = engine.commands.set(commands);
        let socket = paths.docker_socket.clone();
        let _ = engine.kept.set(Arc::new(move || Kept::look(&socket)));
        let docker_socket = Listener::bind(&paths.docker_socket)?;
        let docker_watch_socket = Listener::bind(&paths.docker_watch_socket)?;
        let control_socket = Listener::bind(&paths.control_socket)?;
        log!(
            "ready: Docker on {}, control on {}",
            paths.docker_socket.display(),
            paths.control_socket.display()
        );
        // `hidecore start` did so already. A thread of its own: the folder may be on a disk that
        // does not answer.
        let data_dir = paths.data_dir.clone();
        std::thread::spawn(move || keep_logins_right(&data_dir));
        let refuse = unshared::refuse(&engine, Rule::new(config.clone(), paths.clone()));
        let folders = os::Folders::new(&config, &paths);
        let reads = Reads {
            name: Some(Arc::new(move |path| folders.by_its_share(path))),
            refuse: Some(refuse),
            #[cfg(windows)]
            fast: crate::host::fast_folders(&config, &paths, |_| ()).into(),
            ..Reads::default()
        };
        tokio::spawn(docker::serve(docker_socket, engine.clone(), reads));
        tokio::spawn(docker::watch(docker_watch_socket, engine.clone()));
        let quit = Arc::new(Notify::new());
        let folders = os::Folders::new(&config, &paths);
        let shares = config.machines.shares.iter().map(|share| {
            let share = Share::parse(share);
            Share {
                path: folders.there(&paths.expand(&share.path).to_string_lossy()),
                ..share
            }
        });
        #[cfg(windows)]
        let disk = paths.wsl_dir();
        #[cfg(not(windows))]
        let disk = paths.data_dir.clone();
        let for_machines = Arc::new(ForMachines {
            shares: shares.collect(),
            hidden: folders.every(&os::own_folders(&paths)?),
            ssh: Some(Ssh::beside_this_program(paths.data_dir.join("ssh"))?),
            folders: Some(folders),
            data: paths.data_dir.clone(),
            disk: disk.clone(),
            own_disk: cfg!(target_os = "macos"),
        });
        let usb = Arc::new(usb::Ports::new(paths.clone(), config.usb.clone()));
        tokio::spawn(usb::keep(engine.clone(), usb.clone()));
        let here = Arc::new(Here::new(
            paths.clone(),
            config.kubernetes.port,
            &config.idle,
            usb,
        ));
        tokio::spawn(control::serve(
            control_socket,
            engine.clone(),
            quit.clone(),
            for_machines.clone(),
            here.clone(),
        ));
        let others = others(&engine, &paths, &config, host.cpus, host.memory);
        let ways = here.cluster.ways();
        tokio::spawn(crate::cluster::ways::keep(
            engine.clone(),
            here.cluster.clone(),
        ));
        tokio::spawn(kubernetes::keep(engine.clone(), here));
        tokio::spawn(machines::remember(
            engine.clone(),
            paths.data_dir.join("machines.json"),
        ));
        tokio::spawn(returns::keep(
            engine.clone(),
            paths.data_dir.join("returns"),
        ));
        tokio::spawn(compact::resume(engine.clone()));
        #[cfg(not(target_os = "macos"))]
        crate::login::follow(paths.clone());
        #[cfg(target_os = "macos")]
        if at_login && config.app.menu_bar {
            std::thread::spawn(open_the_app);
        }
        #[cfg(target_os = "linux")]
        crate::desktop::keep(&engine, &config.desktop);
        #[cfg(target_os = "macos")]
        if config.desktop.windows {
            tokio::spawn(crate::screen::keep(engine.clone(), crate::screen::start));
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
        tokio::spawn(ports::forward(engine.clone(), web, for_machines, ways));
        // On Linux the containers mount the folders themselves, whose events the
        // kernel raises.
        if cfg!(not(target_os = "linux")) {
            tokio::spawn(files::forward(engine.clone()));
        }
        tokio::spawn(engine.clone().watch_idle(config.idle.clone()));
        let free = move || migrate::free_space(&disk);
        tokio::spawn(engine.clone().watch_room(free, room::look_again));
        tokio::spawn(machines::watch_idle(
            engine.clone(),
            config.idle.after,
            config.machines.sleep,
        ));

        tokio::select! {
            told = os::told_to_end() => told?,
            () = quit.notified() => {}
        }
        log!("stopping");
        others.end().await;
        let stopped = engine.end().await;
        engine.leave();
        for socket in [
            &paths.docker_socket,
            &paths.docker_watch_socket,
            &paths.control_socket,
        ] {
            let _ = ipc::forget(socket);
        }
        if let Some(socket) = paths.peers_socket() {
            let _ = ipc::forget(&socket);
        }
        login::forget(&paths.run_dir);
        stopped.map(|()| ExitCode::SUCCESS)
    }

    /// The user's other computers (ADR 0045): the socket of this computer, and what listens if
    /// the settings say so. Without the socket nothing listens, as nothing could turn it off.
    fn others(
        engine: &Arc<Engine<Host>>,
        paths: &Paths,
        config: &hidecore_core::config::Config,
        processors: usize,
        memory: u64,
    ) -> Arc<Peers<Host>> {
        // As the engine has it, where the settings do not say.
        let memory = config.vm.memory.map_or_else(
            || match cfg!(target_os = "linux") {
                true => memory,
                false => memory / 2,
            },
            |size| size.0,
        );
        let size = EngineSize {
            processors: config.vm.cpus.unwrap_or(processors as u32),
            memory,
        };
        let system = System::of(paths);
        let builds = config.builds.clone();
        let peers = Peers::new(engine.clone(), paths.clone(), builds, size, system);
        match peers_socket(paths) {
            Ok(Some(socket)) => {
                tokio::spawn(peers::socket::serve(socket, peers.clone()));
                peers.start();
            }
            Ok(None) => {}
            Err(error) => log!("computers: {error}"),
        }
        peers
    }

    /// Where the app and the command line ask about other computers. `None` without a folder of
    /// a login, on Linux.
    fn peers_socket(paths: &Paths) -> io::Result<Option<Listener>> {
        let Some(socket) = paths.peers_socket() else {
            return Ok(None);
        };
        if let Some(folder) = paths.peers_run_dir() {
            private_folder(&folder)?;
        }
        Listener::bind(&socket).map(Some)
    }

    /// Ends for settings that are wrong, which stay so until the user changes them: who
    /// started this is not to try again. The app and `hidecore status` look at the file
    /// themselves, and say the same.
    fn give_up(paths: &Paths, wrong: &io::Error) -> ExitCode {
        // At a login nobody sees what this says elsewhere.
        let kept = private_folder(&paths.data_dir).and_then(|()| log::to_file(&paths.daemon_log()));
        if let Err(error) = kept {
            log!("the log: {error}");
        }
        log!("not started: {wrong}");
        #[cfg(target_os = "macos")]
        if by_launchd() && !login::is_asked(&paths.run_dir) {
            open_the_app();
        }
        #[cfg(target_os = "macos")]
        let tries_again = by_launchd();
        #[cfg(target_os = "linux")]
        let tries_again =
            Manager::Oxinit.has_started_this() && Manager::current() == Manager::Oxinit;
        #[cfg(windows)]
        let tries_again = false;
        // launchd and oxinit know only one end that is final, and that is a good one.
        if tries_again {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(WRONG_EXIT)
        }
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

    /// Docker works without, so what goes wrong is only told. A `DOCKER_CONFIG` of the user's
    /// shell is not known here: that folder waits for the next `hidecore start`.
    fn keep_logins_right(data_dir: &Path) {
        let Some(home) = std::env::home_dir() else {
            return;
        };
        if let Err(error) = logins::after_login(&context::docker_config(&home), data_dir) {
            log!("Docker's logins: {error}");
        }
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
}
