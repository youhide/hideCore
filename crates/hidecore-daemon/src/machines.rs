//! Linux machines, on the host's side (ADR 0023): what clients ask for goes to
//! the agent, and what the agent last said is remembered for while the VM is
//! stopped.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use hidecore_core::computer::NewComputer;
use hidecore_core::data;
use hidecore_core::guest::{AGENT_PORT, AgentMessage, HostMessage, STREAM_PORT, StreamTarget};
use hidecore_core::machine::{
    Choices, Machine, MachineJob, Measured, NewMachine, Progress, Session, Share,
};
use hidecore_core::model::EngineState;
use hidecore_core::protocol::{FrameDecoder, ServerMessage, encode};
use hidecore_platform::ipc::Stream;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::agent::Agent;
use crate::computers;
use crate::control::send;
use crate::engine::{Backend, Engine};
use crate::host::HOST;
use crate::os::{self, Folders};
use crate::ssh::Ssh;

/// What the host gives machines as they start.
#[derive(Default)]
pub struct ForMachines {
    /// Its folders, for those without a list of their own.
    pub shares: Vec<Share>,
    /// What no machine sees of them: hideCore's own folder, with the disk that
    /// has every machine's files.
    pub hidden: Vec<String>,
    pub ssh: Option<Ssh>,
    /// Where the engine has this computer's folders.
    pub folders: Option<Folders>,
    /// hideCore's own folder, with what the engine keeps.
    pub data: PathBuf,
    /// The folder that the engine's disk is in.
    pub disk: PathBuf,
    /// Machines have a disk of their own in the VM (ADR 0037, 2).
    pub own_disk: bool,
}

impl ForMachines {
    /// The path that the engine has for one here.
    fn there(&self, path: &str) -> String {
        match &self.folders {
            Some(folders) => folders.there(path),
            None => path.to_owned(),
        }
    }

    /// A machine may come to be on the machines' own disk, which an older hideCore does not know:
    /// from here on it leaves the data alone. Written down before the guest formats that disk.
    fn mark_data(&self) -> io::Result<()> {
        if self.own_disk {
            data::not_before(data::MACHINES_DISK, &self.data)?;
        }
        Ok(())
    }

    /// What was chosen for a machine, as the engine takes it.
    pub fn choices(&self, mut choices: Choices) -> Choices {
        for share in choices.shares.iter_mut().flatten() {
            share.path = self.there(&share.path);
        }
        choices
    }

    /// What starts a machine.
    pub fn start(&self, name: &str) -> HostMessage {
        let key = self.ssh.as_ref().and_then(|ssh| match ssh.key() {
            Ok(key) => Some(key),
            // It is of use without.
            Err(error) => {
                log!("the key for ssh: {error}");
                None
            }
        });
        HostMessage::StartMachine {
            name: name.to_owned(),
            shares: self.shares.clone(),
            hidden: self.hidden.clone(),
            key,
        }
    }
}

/// Reads the machines there were from `file`, and writes them there whenever
/// they change. For as long as the daemon runs.
pub async fn remember<B: Backend>(engine: Arc<Engine<B>>, file: PathBuf) {
    match std::fs::read(&file) {
        Ok(text) => match serde_json::from_slice::<Vec<Machine>>(&text) {
            Ok(mut machines) => {
                for machine in &mut machines {
                    machine.without_the_vm();
                }
                engine.note_machines(machines);
            }
            Err(error) => log!("{}: {error}", file.display()),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => log!("{}: {error}", file.display()),
    }
    let mut machines = engine.machines();
    machines.borrow_and_update();
    while machines.changed().await.is_ok() {
        let now = machines.borrow_and_update().clone();
        let written = serde_json::to_vec(&now)
            .map_err(io::Error::other)
            .and_then(|text| {
                let new = file.with_extension("json.new");
                std::fs::write(&new, text)?;
                std::fs::rename(&new, &file)
            });
        if let Err(error) = written {
            log!("{}: {error}", file.display());
        }
    }
}

/// Puts the machines to sleep that nobody has used for `after`. `sleep` is what
/// the setting says for machines without a choice of their own. For as long as
/// the daemon runs.
pub async fn watch_idle<B: Backend>(engine: Arc<Engine<B>>, after: Duration, sleep: bool) {
    let tick = (after / 4).clamp(Duration::from_secs(1), Duration::from_secs(30));
    let mut machines = engine.machines();
    let mut quiet: HashMap<String, Instant> = HashMap::new();
    loop {
        tokio::select! {
            changed = machines.changed() => if changed.is_err() {
                return;
            },
            () = tokio::time::sleep(tick) => {}
        }
        let now = machines.borrow_and_update().clone();
        for name in due(&now, &mut quiet, sleep, after, Instant::now()) {
            match put_to_sleep(&engine, &name, sleep).await {
                Ok(()) => log!(
                    "nothing used machine {name} for {} s: asleep",
                    after.as_secs()
                ),
                Err(error) => log!("machine {name}: {error}"),
            }
            // Tried again after as long, if it did not work.
            quiet.remove(&name);
        }
    }
}

/// The machines whose time has come. `quiet` is since when each is not in use.
fn due(
    machines: &[Machine],
    quiet: &mut HashMap<String, Instant>,
    sleep: bool,
    after: Duration,
    now: Instant,
) -> Vec<String> {
    let idle = |machine: &&Machine| machine.running && machine.in_use(sleep).is_none();
    let idle: Vec<_> = machines.iter().filter(idle).collect();
    quiet.retain(|name, _| idle.iter().any(|machine| machine.name == *name));
    idle.into_iter()
        .filter(|machine| {
            let since = quiet.entry(machine.name.clone()).or_insert(now);
            now.duration_since(*since) >= after
        })
        .map(|machine| machine.name.clone())
        .collect()
}

async fn put_to_sleep<B: Backend>(
    engine: &Arc<Engine<B>>,
    name: &str,
    sleep: bool,
) -> io::Result<()> {
    // No session begins meanwhile, and one that began is seen.
    let _alone = engine.sleep.write().await;
    let machines = engine.machines();
    let idle = machines
        .borrow()
        .iter()
        .any(|machine| machine.name == name && machine.in_use(sleep).is_none());
    if !idle {
        return Err(io::Error::other("in use again"));
    }
    // Not activity: nobody asked for it.
    let Some(stream) = engine.connect_up(AGENT_PORT).await? else {
        return Ok(());
    };
    let stop = HostMessage::StopMachine {
        name: name.to_owned(),
        asleep: true,
    };
    answer(Agent::greet(stream).await?, stop).await
}

/// Starts the machines that are to run whenever the VM does, unless the user
/// turned them off. `machines` is what the guest says when it has started.
pub async fn start_kept<B: Backend>(
    engine: Arc<Engine<B>>,
    machines: Vec<Machine>,
    host: Arc<ForMachines>,
) {
    for machine in machines {
        if !machine.returns() || machine.running {
            continue;
        }
        if let Err(error) = ask(&engine, host.start(&machine.name)).await {
            log!("machine {}: {error}", machine.name);
        }
    }
}

/// Asks the agent for something that is done or not. Starts the VM.
pub async fn ask<B: Backend>(engine: &Arc<Engine<B>>, message: HostMessage) -> io::Result<()> {
    let _activity = engine.activity();
    let agent = Agent::greet(engine.connect(AGENT_PORT).await?).await?;
    answer(agent, message).await
}

pub async fn answer(agent: Agent, message: HostMessage) -> io::Result<()> {
    match reply(agent, message).await? {
        AgentMessage::Done => Ok(()),
        other => Err(io::Error::other(format!("unexpected {other:?}"))),
    }
}

async fn reply(mut agent: Agent, message: HostMessage) -> io::Result<AgentMessage> {
    agent.send(&message).await?;
    match agent.next().await? {
        // In the agent's words, which are for the user.
        AgentMessage::Error { message } => Err(io::Error::other(message)),
        other => Ok(other),
    }
}

/// Asks the agent for something that it knows. Starts the VM.
pub async fn question<B: Backend>(
    engine: &Arc<Engine<B>>,
    message: HostMessage,
) -> io::Result<AgentMessage> {
    let _activity = engine.activity();
    let agent = Agent::greet(engine.connect(AGENT_PORT).await?).await?;
    reply(agent, message).await
}

/// Adds up what a machine's files take, and what there is. Starts the VM.
pub async fn measure<B: Backend>(
    engine: &Arc<Engine<B>>,
    name: String,
    host: &ForMachines,
) -> io::Result<Measured> {
    match question(engine, HostMessage::MeasureMachine { name }).await? {
        AgentMessage::Measured(mut measured) => {
            if let Some(here) = os::room(&host.disk) {
                measured.room = measured.room.min(here);
                if let Some(moves) = &mut measured.moves {
                    moves.room = moves.room.min(here);
                }
            }
            Ok(measured)
        }
        other => Err(io::Error::other(format!("unexpected {other:?}"))),
    }
}

/// Makes a machine and tells the client how it goes. A client that leaves
/// gives it up.
pub async fn make<B: Backend>(
    mut client: Stream,
    engine: &Arc<Engine<B>>,
    mut machine: NewMachine,
    host: &ForMachines,
) -> io::Result<()> {
    machine.choices = host.choices(machine.choices);
    let may = engine.may_choose(&machine.name, &machine.choices);
    if let Err(error) = may.and_then(|()| host.mark_data()) {
        let message = error.to_string();
        return send(&mut client, &ServerMessage::Error { message }).await;
    }
    let new = Some(machine.name.clone());
    follow(client, engine, StreamTarget::NewMachine { machine }, new).await
}

/// Makes a whole computer, as [`make`] makes a machine.
pub async fn make_computer<B: Backend>(
    mut client: Stream,
    engine: &Arc<Engine<B>>,
    new: NewComputer,
    host: &ForMachines,
) -> io::Result<()> {
    let is_machine = (engine.machines().borrow().iter()).any(|one| one.name == new.name);
    let begun = match engine.computers.get() {
        _ if is_machine => Err(format!("a machine called {} exists already", new.name)),
        None => Err("whole computers are not there on Windows yet".to_owned()),
        Some(computers) => match computers::installer(&host.data) {
            Some(get) => Ok((computers.clone(), get)),
            None => Err(format!(
                "there is no {} for this computer yet",
                new.kept.title()
            )),
        },
    };
    let (computers, get) = match begun {
        Ok(begun) => begun,
        Err(message) => return send(&mut client, &ServerMessage::Error { message }).await,
    };
    let given_up = Arc::new(AtomicBool::new(false));
    let (tell, mut told) = mpsc::unbounded_channel();
    let stops = given_up.clone();
    let making = tokio::spawn(async move { computers.make(new, get, stops, tell).await });
    let mut more = [0];
    loop {
        tokio::select! {
            progress = told.recv() => match progress {
                Some(progress) => {
                    if send(&mut client, &ServerMessage::Progress { progress }).await.is_err() {
                        break;
                    }
                }
                None => {
                    let progress = match making.await.map_err(io::Error::other)? {
                        Ok(()) => Progress::Done,
                        Err(error) => Progress::Failed { message: error.to_string() },
                    };
                    return send(&mut client, &ServerMessage::Progress { progress }).await;
                }
            },
            // Nothing more is to be said: the client left.
            _ = client.read(&mut more) => break,
        }
    }
    // What was begun clears up after itself.
    given_up.store(true, Ordering::Relaxed);
    Ok(())
}

/// Does something that takes a while with a machine that is there, as [`make`] does.
pub async fn work<B: Backend>(
    mut client: Stream,
    engine: &Arc<Engine<B>>,
    job: MachineJob,
    host: &ForMachines,
) -> io::Result<()> {
    let new = match &job {
        MachineJob::Copy { to, .. } => Some(to.clone()),
        _ => None,
    };
    // A machine that goes back stays where it is.
    if !matches!(job, MachineJob::Back { .. })
        && let Err(error) = host.mark_data()
    {
        let message = error.to_string();
        return send(&mut client, &ServerMessage::Error { message }).await;
    }
    let room = os::room(&host.disk);
    follow(client, engine, StreamTarget::MachineJob { job, room }, new).await
}

/// Has the agent do something and tells the client how it goes. `new` is the machine that
/// it makes, if it makes one.
pub async fn follow<B: Backend>(
    mut client: Stream,
    engine: &Arc<Engine<B>>,
    target: StreamTarget,
    new: Option<String>,
) -> io::Result<()> {
    if let Some(name) = new.as_ref().filter(|name| engine.has_name(name)) {
        let message = format!(
            "{name}.{} leads to something in Docker already: give the machine another name",
            hidecore_core::domains::SUFFIX
        );
        return send(&mut client, &ServerMessage::Error { message }).await;
    }
    if let (Some(name), Some(computers)) = (&new, engine.computers.get())
        && computers.has(name)
    {
        let message = format!("a machine called {name} exists already");
        return send(&mut client, &ServerMessage::Error { message }).await;
    }
    let _activity = engine.activity();
    let mut guest = match open(engine, target).await {
        Ok(guest) => guest,
        Err(error) => {
            let message = error.to_string();
            return send(&mut client, &ServerMessage::Error { message }).await;
        }
    };
    let mut decoder = FrameDecoder::new();
    let mut buffer = [0; 4096];
    let mut more = [0];
    loop {
        while let Some(progress) = decoder.next_message().map_err(io::Error::other)? {
            let last = matches!(progress, Progress::Done | Progress::Failed { .. });
            if progress == Progress::Done
                && let Some(name) = &new
            {
                // Each begins without, whatever one of its name had.
                engine.allow_commands(name, false)?;
            }
            let sent = send(&mut client, &ServerMessage::Progress { progress }).await;
            if last {
                return sent;
            }
            if sent.is_err() {
                // It left while it was told something.
                return give_up(guest).await;
            }
        }
        tokio::select! {
            read = guest.read(&mut buffer) => match read? {
                0 => {
                    let progress = Progress::Failed {
                        message: format!("the {HOST} stopped"),
                    };
                    return send(&mut client, &ServerMessage::Progress { progress }).await;
                }
                read => decoder.push(&buffer[..read]),
            },
            read = client.read(&mut more) => {
                if !matches!(read, Ok(1..)) {
                    return give_up(guest).await;
                }
            }
        }
    }
}

/// Has the agent give up what it does, and waits until it has undone it: what it stopped has
/// to start again, for which the engine has to stay up.
async fn give_up(mut guest: impl AsyncRead + AsyncWrite + Unpin) -> io::Result<()> {
    guest.shutdown().await?;
    tokio::io::copy(&mut guest, &mut tokio::io::sink()).await?;
    Ok(())
}

/// Runs a program in a machine and carries it to its end.
pub async fn session<B: Backend>(
    client: Stream,
    engine: &Arc<Engine<B>>,
    mut session: Session,
    host: &ForMachines,
) -> io::Result<()> {
    session.folder = session.folder.map(|folder| host.there(&folder));
    let machine = session.machine.clone();
    carry(
        client,
        engine,
        &machine,
        StreamTarget::Session { session },
        host,
    )
    .await
}

/// Leads to an SSH server in a machine, until either end closes.
pub async fn ssh<B: Backend>(
    client: Stream,
    engine: &Arc<Engine<B>>,
    machine: String,
    host: &ForMachines,
) -> io::Result<()> {
    let name = machine.clone();
    carry(client, engine, &name, StreamTarget::Ssh { machine }, host).await
}

/// Joins a client to what runs in a machine, which is started first if it does
/// not run.
async fn carry<B: Backend>(
    mut client: Stream,
    engine: &Arc<Engine<B>>,
    machine: &str,
    target: StreamTarget,
    host: &ForMachines,
) -> io::Result<()> {
    let _activity = engine.activity();
    let mut state = engine.state();
    let begun = async {
        // Until it is open, and the guest has said so.
        let _awake = engine.sleep.read().await;
        ask(engine, host.start(machine)).await?;
        let mut guest = open(engine, target).await?;
        // The answer, and no byte more: what comes after it is not a frame.
        let mut head = [0; 4];
        guest.read_exact(&mut head).await?;
        let mut frame = vec![0; u32::from_be_bytes(head) as usize];
        guest.read_exact(&mut frame).await?;
        match serde_json::from_slice(&frame).map_err(io::Error::other)? {
            AgentMessage::Done => Ok(guest),
            AgentMessage::Error { message } => Err(io::Error::other(message)),
            other => Err(io::Error::other(format!("unexpected {other:?}"))),
        }
    };
    let guest = match begun.await {
        Ok(guest) => guest,
        Err(error) => {
            let message = error.to_string();
            return send(&mut client, &ServerMessage::Error { message }).await;
        }
    };
    send(&mut client, &ServerMessage::Done).await?;
    tokio::select! {
        result = hidecore_stream::relay(client, guest) => match result {
            // Either end may be gone first.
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
    }
}

async fn open<B: Backend>(engine: &Arc<Engine<B>>, target: StreamTarget) -> io::Result<Stream> {
    let mut guest = engine.connect(STREAM_PORT).await?;
    guest
        .write_all(&encode(&target).map_err(io::Error::other)?)
        .await?;
    Ok(guest)
}

#[cfg(test)]
mod tests {
    use hidecore_core::guest::Protocol;
    use hidecore_core::machine::{Port, Rest};

    use super::*;

    fn machine(name: &str) -> Machine {
        Machine {
            name: name.into(),
            distro: "alpine".into(),
            release: "3.25".into(),
            running: true,
            ports: Vec::new(),
            shells: 0,
            windows: 0,
            left: Vec::new(),
            rest: Rest::WithTheVm,
            choices: Choices::default(),
            ssh: Default::default(),
            commands: false,
            snapshots: Vec::new(),
            clones: false,
        }
    }

    #[test]
    fn data_with_a_disk_for_machines_is_not_for_an_older_hidecore() {
        let data = tempfile::tempdir().unwrap();
        let mut machines = ForMachines {
            data: data.path().to_owned(),
            ..Default::default()
        };
        let mark = data.path().join("data.json");
        machines.mark_data().unwrap();
        assert!(!mark.exists());
        machines.own_disk = true;
        machines.mark_data().unwrap();
        let mark = std::fs::read_to_string(mark).unwrap();
        assert!(mark.contains("\"format\":3,"), "{mark}");
        // This one opens it.
        data::check(data.path()).unwrap();
    }

    #[test]
    fn sleeps_once_nobody_used_it_for_long_enough() {
        let after = Duration::from_secs(300);
        let begin = Instant::now();
        let at = |secs| begin + Duration::from_secs(secs);
        let mut quiet = HashMap::new();
        let idle = [machine("a")];
        assert!(due(&idle, &mut quiet, true, after, at(0)).is_empty());
        assert!(due(&idle, &mut quiet, true, after, at(299)).is_empty());
        // A shell in between starts the time anew.
        let used = [Machine {
            shells: 1,
            windows: 0,
            ..machine("a")
        }];
        assert!(due(&used, &mut quiet, true, after, at(301)).is_empty());
        assert!(due(&idle, &mut quiet, true, after, at(400)).is_empty());
        assert_eq!(due(&idle, &mut quiet, true, after, at(700)), ["a"]);
        // The setting says never.
        assert!(due(&idle, &mut quiet, false, after, at(9999)).is_empty());
    }

    #[test]
    fn what_keeps_one_awake() {
        let port = |port, taken| {
            vec![Port {
                port,
                protocol: Protocol::Tcp,
                taken,
            }]
        };
        let kept = |keep_running| Choices {
            keep_running,
            ..Choices::default()
        };
        let awake = [
            Machine {
                ports: port(5432, false),
                ..machine("port")
            },
            // Its name leads to it.
            Machine {
                ports: port(3000, true),
                ..machine("pages")
            },
            Machine {
                left: vec!["tmux: server".into()],
                ..machine("left")
            },
            Machine {
                choices: kept(Some(true)),
                ssh: Default::default(),
                commands: false,
                ..machine("kept")
            },
            Machine {
                running: false,
                ..machine("off")
            },
        ];
        let asleep = [
            Machine {
                ports: port(5432, true),
                ..machine("taken")
            },
            machine("idle"),
        ];
        let all: Vec<_> = awake.into_iter().chain(asleep).collect();
        let mut quiet = HashMap::new();
        let now = Instant::now();
        let due = due(&all, &mut quiet, true, Duration::ZERO, now);
        assert_eq!(due, ["taken", "idle"]);
        let own = Machine {
            choices: kept(Some(false)),
            ssh: Default::default(),
            commands: false,
            ..machine("own")
        };
        assert!(own.in_use(false).is_none(), "its own choice goes first");
    }
}
