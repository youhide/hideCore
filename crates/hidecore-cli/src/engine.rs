//! The commands about the engine as a whole: starting it, stopping it, how it is.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use hidecore_client::control::Client;
use hidecore_core::cgroups;
use hidecore_core::computer::Order;
use hidecore_core::data;
use hidecore_core::desktop::NoWindows;
use hidecore_core::kubernetes::State;
use hidecore_core::kvm;
use hidecore_core::model::{EngineState, EnvironmentKind, Https};
use hidecore_core::open_files;
use hidecore_core::paths::Paths;
use hidecore_core::protocol::{ClientMessage, ServerMessage};
use hidecore_core::room::RoomLeft;

use hidecore_client::activity;
use hidecore_client::config::{self, TEMPLATE};
use hidecore_client::context;
use hidecore_client::migrate::{Side, find_source};
use hidecore_client::show::{Size, trusted, why_lost};
use hidecore_client::terminal::Found;
use hidecore_client::{computers, kubeconfig, kubernetes, usb};
use hidecore_platform::log;

use crate::migrate;
use crate::{Command, service, tools};

pub fn run(command: Command, paths: &Paths, home: &Path) -> io::Result<()> {
    match command {
        #[cfg(windows)]
        Command::Start { at_login: true } => service::start(paths, &service::app()?),
        Command::Start { .. } => start(paths, home),
        Command::SetUp => set_up(paths, home),
        #[cfg(windows)]
        Command::Stop { for_update: true } => {
            if !service::stop_for_update(paths)? {
                std::process::exit(service::NOTHING_RAN);
            }
            Ok(())
        }
        Command::Stop { .. } => stop(paths),
        Command::Restart => {
            config::check(paths)?;
            service::stop(paths)?;
            start(paths, home)
        }
        Command::Status { memory } => status(paths, home, memory),
        Command::Logs { follow, console } => logs(paths, follow, console),
        Command::Config => edit(paths),
        #[cfg(windows)]
        Command::Compact {
            yes,
            copy_to,
            no_copy,
        } => {
            if !Client::is_current(&paths.control_socket) {
                start(paths, home)?;
            }
            let mut client = Client::wait(&paths.control_socket, Duration::from_secs(30))?;
            let wishes = crate::compact::Wishes {
                yes,
                copy_to,
                no_copy,
            };
            crate::compact::run(&mut client, &wishes)
        }
        Command::Delete { yes } => delete(paths, home, yes),
        Command::Leave => leave(paths, home),
        Command::Migrate {
            from,
            dry_run,
            anonymous_volumes,
        } => {
            let (name, socket) = find_source(&from, &context::docker_config(home), home)?;
            // Where people reach another engine, there may be a link to this one.
            let real = |socket: &Path| socket.canonicalize().ok();
            if real(&socket).is_some_and(|socket| Some(socket) == real(&paths.docker_socket)) {
                return Err(io::Error::other(format!("{from} is hideCore itself")));
            }
            let source = Side::connect(&name, &socket)?;
            let target = Side::connect("hideCore", &paths.docker_socket)?;
            migrate::run(
                &source,
                &target,
                &paths.control_socket,
                dry_run,
                anonymous_volumes,
            )
        }
        Command::Machine(_)
        | Command::Volume(_)
        | Command::Computers { .. }
        | Command::Kubernetes(_)
        | Command::Device(_)
        | Command::Shell { .. }
        | Command::Ssh(_)
        | Command::SshProxy { .. } => unreachable!("run before"),
    }
}

fn start(paths: &Paths, home: &Path) -> io::Result<()> {
    let begun = Instant::now();
    let app = service::app()?;
    // The daemon would say so only in its log.
    data::check(&paths.data_dir)?;
    // These need no engine, and it does not need them: a start that fails leaves
    // them done, and they do not hold one back.
    let commands = offer_commands(&app, paths, home);
    // A daemon that answers as this version is left running.
    if !Client::is_current(&paths.control_socket) {
        service::start(paths, &app)?;
    }
    let mut client = Client::wait(&paths.control_socket, Duration::from_secs(30))?;
    client.ask(&ClientMessage::Start)?;
    let docker_config = context::docker_config(home);
    context::install(&docker_config, &paths.docker_socket)?;
    let (plugins, found) = commands?;
    println!(
        "hideCore is running ({:.1} s).",
        begun.elapsed().as_secs_f64()
    );
    for plugin in &plugins {
        println!(
            "`docker {}` now comes with hideCore.",
            &plugin["docker-".len()..]
        );
    }
    // hideCore runs all the same where the shell's file cannot be changed.
    match found.unwrap_or(Found::No) {
        Found::Ours { new: true } => {
            println!("Terminals you open from now on have the docker command.");
        }
        Found::No => println!(
            "Terminals on this {} find no docker command: add {} to your PATH for hideCore's.",
            service::COMPUTER,
            tools::folder(&app, &paths.data_dir).display()
        ),
        Found::Ours { new: false } | Found::Already => {}
    }
    // hideCore runs all the same if Docker's configuration cannot be changed.
    match context::take_once(&docker_config, &paths.data_dir) {
        Ok(true) => println!("Docker commands go to hideCore now."),
        Ok(false) => {}
        Err(error) => println!("Docker's configuration stays as it is: {error}"),
    }
    if !context::is_current(&docker_config) {
        println!("Docker uses it after: docker context use {}", context::NAME);
    }
    if let Some(name) = context::overruled() {
        println!(
            "{name} is set in this terminal, and Docker goes by that first. To use hideCore, take \
             it out of your shell's settings and open a new terminal."
        );
    }
    Ok(())
}

/// Puts Docker's tools where they are missing, and sees to it that the user's
/// terminals find the commands in hideCore's folder. Returns the plugins that Docker
/// did not have, and how the terminals do.
fn offer_commands(
    app: &Path,
    paths: &Paths,
    home: &Path,
) -> io::Result<(Vec<&'static str>, io::Result<Found>)> {
    let bundled = app.join(service::TOOLS);
    // A build for development may have none.
    if !bundled.is_dir() {
        return Ok((Vec::new(), Ok(Found::Already)));
    }
    let docker_config = context::docker_config(home);
    let plugins = tools::offer(&bundled, &docker_config, &paths.data_dir);
    // Also where Docker's plugins could not be had: `docker` works without them.
    let found = tools::offer_to_terminals(app, &paths.data_dir, home);
    Ok((plugins?, found))
}

/// What is left of a start whose daemon answered too late, or that macOS held back
/// until the user allowed it. Nothing starts or wakes up, and what is done already, or
/// was undone by the user, stays as it is.
fn set_up(paths: &Paths, home: &Path) -> io::Result<()> {
    let commands = offer_commands(&service::app()?, paths, home);
    // Docker is not sent to where nobody answers.
    let docker = if Client::is_current(&paths.control_socket) {
        take_docker(paths, &context::docker_config(home))
    } else {
        Ok(())
    };
    commands?.1?;
    docker
}

/// Has the context of hideCore, and makes it the current one if it never was.
fn take_docker(paths: &Paths, docker_config: &Path) -> io::Result<()> {
    context::install(docker_config, &paths.docker_socket)?;
    context::take_once(docker_config, &paths.data_dir).map(drop)
}

fn stop(paths: &Paths) -> io::Result<()> {
    if service::stop(paths)? {
        println!("hideCore stopped.");
    } else {
        println!("hideCore is not running.");
    }
    if let Err(wrong) = config::check(paths) {
        println!("It cannot start before this is right: {wrong}");
    }
    Ok(())
}

fn status(paths: &Paths, home: &Path, memory: bool) -> io::Result<()> {
    let (passed_over, wrong) = match config::check(paths) {
        Ok((config, _)) => (config.passed_over, None),
        Err(wrong) => (None, Some(wrong)),
    };
    let Some(mut client) = Client::connect(&paths.control_socket)? else {
        if let Some(wrong) = wrong {
            println!("hideCore does not run, and cannot start: {wrong}");
        } else if service::is_due(paths) {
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
        EngineState::Stopped => "starts when Docker is used",
        EngineState::Starting => "is starting",
        EngineState::Running => "",
        EngineState::Frozen if status.room == RoomLeft::None => "stands still until there is room",
        EngineState::Frozen => "is paused until it is used",
        EngineState::Stopping => "is stopping",
    };
    if status.compacting {
        println!("{}.", hidecore_core::disk::COMPACTING);
    } else if state.is_empty() {
        println!("hideCore is running.");
    } else {
        println!("hideCore is running; the {} {state}.", service::HOST);
    }
    if let Some(waits) = &status.waits {
        println!("{waits}");
    }
    #[cfg(windows)]
    if !status.compacting
        && let Some(copy) = service::copy_of_the_disk(paths)
    {
        println!("{copy}.");
    }
    // As after a package was installed over another: what runs goes on until then.
    let (theirs, ours) = (client.version(), env!("CARGO_PKG_VERSION"));
    if theirs != ours {
        println!(
            "It is still version {theirs}. `hidecore start` changes to {ours}, which stops what \
             runs; Docker starts again the containers with a restart policy."
        );
    }
    if let Some(wrong) = wrong {
        println!("It goes on with the settings it has, and could not start again: {wrong}");
    }
    if let Some(vm) = status.vm {
        println!("The {} takes {} of memory.", service::HOST, Size(vm.memory));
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
    // One that sleeps is not woken for it.
    if status.state == EngineState::Running
        && let Some(snapshots) = crate::volumes::sum(&mut client)
    {
        println!("{snapshots}");
    }
    if let Some(passed_over) = passed_over {
        println!("{passed_over}");
    }
    if let Some(missed) = cgroups::missed(&status.lacking) {
        println!("{missed}");
    }
    if let Some(few) = open_files::too_few(status.most_files) {
        println!("{few}");
    }
    if let Some(trouble) = &status.machines_trouble {
        println!("{}", hidecore_client::machines::missing(trouble));
    }
    // Without a desktop there is nothing that the user could do.
    if let Some(why) = &status.no_windows
        && *why != NoWindows::NoDesktop
    {
        println!("{why}");
    }
    let kubernetes = &status.kubernetes;
    if kubernetes.wanted || kubernetes.cluster.state != State::Off {
        println!("Kubernetes is {}.", kubernetes::state(kubernetes));
        if let Some(trouble) = &kubernetes.trouble {
            println!("  {trouble}");
        }
    }
    for device in usb::in_linux(&status.usb) {
        println!(
            "{} is in Linux, and hideCore does not go to sleep meanwhile.",
            usb::name(device)
        );
    }
    if status.kvm_refuses {
        println!("{}", kvm::REFUSED);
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
    if let Some(text) = status.room.text() {
        println!("{text}");
    }
    for lost in &status.lost_ports {
        println!("{}", why_lost(lost));
    }
    if let Some(certificates) = &status.certificates {
        if let Some(text) = trusted(certificates) {
            println!("{text}");
        }
        if certificates.changed {
            println!(
                "The certificates of this computer have changed since the engine started. It takes \
                 them after `hidecore restart`."
            );
        }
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

fn logs(paths: &Paths, follow: bool, console: bool) -> io::Result<()> {
    let path = if console {
        paths.data_dir.join("logs").join("console.log")
    } else {
        paths.daemon_log()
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
    let old = fs::File::open(log::before(&path)).and_then(|mut old| io::copy(&mut old, &mut out));
    let written = match old {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => io::copy(&mut file, &mut out).and_then(|_| out.flush()),
    };
    written.unwrap_or_else(|error| crate::end_unread(&error));
    if !follow {
        return Ok(());
    }
    loop {
        std::thread::sleep(Duration::from_millis(200));
        let buffer = log::read_on(&path, &mut file)?;
        let written = out.write_all(&buffer).and_then(|()| out.flush());
        written.unwrap_or_else(|error| crate::end_unread(&error));
    }
}

fn edit(paths: &Paths) -> io::Result<()> {
    let file = &paths.config_file;
    if !file.exists() {
        fs::create_dir_all(file.parent().expect("the configuration's folder"))?;
        fs::write(file, TEMPLATE)?;
    }
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .ok()
        .filter(|editor| !editor.trim().is_empty());
    let status = match editor {
        Some(editor) => service::in_shell(&editor, file).status()?,
        None => service::editor().arg(file).status()?,
    };
    if !status.success() {
        return Err(io::Error::other("the editor failed"));
    }
    config::check(paths)?;
    println!("{} is valid.", file.display());
    println!("It applies when hideCore starts again: hidecore restart");
    Ok(())
}

/// How long whole computers may take to turn off: longer than their program waits
/// (`GRACE` in `hidecore-platform`), to hear what it says then.
const PATIENCE: Duration = Duration::from_secs(95);

/// What a package has each user's hideCore do before it is removed: it stops, and
/// leaves nothing behind that leads to a program that is gone. The data stays.
fn leave(paths: &Paths, home: &Path) -> io::Result<()> {
    if !service::is_ours(&service::app()?) {
        return Ok(());
    }
    #[cfg(windows)]
    service::wait_for_the_disk(paths);
    // Nobody is here to ask: one that does not turn off keeps running, and says so.
    match computers::end(paths, Order::TurnOff, PATIENCE) {
        Ok(on) if on.is_empty() => {}
        Ok(on) => println!("Still on, for you to turn off: {}.", on.join(", ")),
        Err(error) => println!("Could not turn the computers off: {error}"),
    }
    // Each also where another fails: the program goes in any case.
    let stopped = service::stop(paths);
    #[cfg(not(target_os = "macos"))]
    service::close_app(paths);
    let withdrawn = withdraw(paths, &context::docker_config(home));
    let tidied = service::tidy(paths);
    stopped.and(withdrawn).and(tidied)
}

/// Takes the context and the links back from Docker's configuration, and the cluster from
/// Kubernetes'.
fn withdraw(paths: &Paths, docker_config: &Path) -> io::Result<()> {
    let docker = context::withdraw(docker_config, &paths.data_dir);
    #[cfg(unix)]
    let docker = docker.and(hidecore_client::terminal::withdraw(&paths.data_dir));
    let tools = tools::withdraw(docker_config, &paths.data_dir);
    let home = paths.expand("~");
    let kubernetes = kubeconfig::remove(&kubeconfig::usual(&home), &kubeconfig::note(paths));
    let own = kubernetes::remove_file(&kubernetes::own_kubeconfig(paths));
    docker.and(tools).and(kubernetes).and(own)
}

fn delete(paths: &Paths, home: &Path, yes: bool) -> io::Result<()> {
    let data = service::Data::of(paths)?;
    #[cfg(windows)]
    let may_stay = data.may_stay();
    #[cfg(windows)]
    if let Some(copy) = &may_stay {
        println!("{copy}.\nThat is not deleted here.\n");
    }
    if !yes {
        print!(
            "This deletes every container, image, volume and machine in hideCore, with their \
             snapshots, in {}.\n\
             Type `delete` to go on: ",
            data.place()
        );
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if answer.trim() != "delete" {
            println!("Nothing deleted.");
            return Ok(());
        }
    }
    service::stop(paths)?;
    let on = computers::end(paths, Order::Cut, Duration::from_secs(10))?;
    if !on.is_empty() {
        let on = format!("nothing was deleted: still on: {}", on.join(", "));
        return Err(io::Error::other(on));
    }
    kubernetes::forget(paths)?;
    withdraw(paths, &context::docker_config(home))?;
    data.remove()?;
    #[cfg(windows)]
    if may_stay.is_some() {
        println!("hideCore's data is gone, but for that copy of its disk, if it is there.");
        return Ok(());
    }
    println!("hideCore's data is gone. `hidecore start` begins anew.");
    #[cfg(target_os = "linux")]
    if let Some(left) = service::left() {
        println!("{left}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Homebrew and the packages run on every computer they leave, also where
    /// hideCore was never started.
    #[test]
    fn nothing_is_taken_back_where_nothing_was_put() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(home.path());
        withdraw(&paths, &home.path().join(".docker")).unwrap();
        service::tidy(&paths).unwrap();
        assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
    }

    /// Each opening of the app does it again.
    #[test]
    fn docker_is_taken_after_a_start_that_failed_and_only_once() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(home.path());
        let docker = home.path().join(".docker");
        take_docker(&paths, &docker).unwrap();
        assert_eq!(context::current(&docker).as_deref(), Some(context::NAME));
        // The user goes elsewhere, and stays there.
        context::switch_to(&docker, None).unwrap();
        take_docker(&paths, &docker).unwrap();
        assert_eq!(context::current(&docker), None);
        assert!(context::host(&docker, context::NAME).unwrap().is_some());
    }

    /// The tools' own part is with them on Windows.
    #[cfg(unix)]
    #[test]
    fn leaving_takes_back_what_is_ours_and_no_more() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(home.path());
        let docker = home.path().join(".docker");
        context::install(&docker, &paths.docker_socket).unwrap();
        let config = r#"{"auths":{"example.org":{}},"currentContext":"hidecore"}"#;
        fs::write(docker.join("config.json"), config).unwrap();
        let bundled = home.path().join("hideCore.app/Contents/Resources/docker");
        tools::offer(&bundled, &docker, &paths.data_dir).unwrap();
        fs::create_dir_all(paths.data_dir.join("data")).unwrap();
        let plugins = docker.join("cli-plugins");
        std::os::unix::fs::symlink("/somebody/docker-scan", plugins.join("docker-scan")).unwrap();

        // Twice: the second time there is nothing left to do.
        for _ in 0..2 {
            withdraw(&paths, &docker).unwrap();
            assert_eq!(context::current(&docker), None);
            assert_eq!(context::host(&docker, context::NAME).unwrap(), None);
            let left = fs::read_dir(&plugins).unwrap();
            let left: Vec<_> = left.map(|file| file.unwrap().file_name()).collect();
            assert_eq!(left, ["docker-scan"]);
        }
        let config = fs::read_to_string(docker.join("config.json")).unwrap();
        assert!(config.contains("example.org"), "{config}");
        assert!(paths.data_dir.join("data").is_dir());
    }
}
