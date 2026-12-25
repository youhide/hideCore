//! Kubernetes, from this computer's side (ADR 0038): whether it is wanted, the port of its
//! API, and the user's kubeconfig. The cluster itself is the agent's.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use hidecore_client::kubernetes::{own_kubeconfig, remove_file, room_file};
use hidecore_client::{config, kubeconfig};
use hidecore_core::config::{FreezePolicy, IdleConfig};
use hidecore_core::guest::{AGENT_PORT, AgentMessage, HostMessage, STREAM_PORT, StreamTarget};
use hidecore_core::kubernetes::{API_PORT, Credentials, Room};
use hidecore_core::machine::Progress;
use hidecore_core::model::EngineState;
use hidecore_core::paths::Paths;
use hidecore_core::protocol::{FrameDecoder, ServerMessage, encode};
use hidecore_platform::ipc::Stream;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, MutexGuard, watch};
use tokio::task::JoinHandle;

use crate::agent::Agent;
use crate::cluster::Cluster;
use crate::control::send;
use crate::engine::{Backend, Engine};
use crate::host::HOST;
use crate::machines;
use crate::ports;
use crate::usb::Ports;

/// Who listens for the API, and at which port.
type Listening = Option<(u16, JoinHandle<()>)>;

/// Where everything below is this computer's, by its paths in the engine: a pod that wants a
/// folder there which the engine does not have is refused, in place of an empty one.
const PLACES: &[&str] = if cfg!(target_os = "macos") {
    &["/Users", "/Volumes", "/private"]
} else if cfg!(windows) {
    &["/mnt"]
} else {
    &["/home", "/mnt", "/media", "/run/media"]
};

/// How many ports after the usual one are tried when something else has that.
const OTHERS: u16 = 100;

/// What this computer has of the cluster.
pub struct Here {
    paths: Paths,
    /// The user's kubeconfig.
    kubeconfig: PathBuf,
    port: Option<u16>,
    /// How long nobody may use a cluster with nothing of the user's before it stands still.
    rests: Option<Duration>,
    /// What runs in it, for who looks.
    pub cluster: Arc<Cluster>,
    /// What of this computer's is plugged in and goes to Linux.
    pub usb: Arc<Ports>,
    /// Turning on and off go one after the other. What is in it listens for the API.
    turn: Mutex<Listening>,
    /// How often it was to be off: turning on takes minutes, and ends at the next one.
    offs: watch::Sender<u32>,
}

impl Here {
    pub fn new(paths: Paths, port: Option<u16>, idle: &IdleConfig, usb: Arc<Ports>) -> Self {
        Self {
            kubeconfig: kubeconfig::usual(&paths.expand("~")),
            paths,
            port,
            rests: (idle.freeze != FreezePolicy::Never).then_some(idle.after),
            cluster: Arc::default(),
            usb,
            turn: Mutex::default(),
            offs: watch::Sender::default(),
        }
    }

    fn last_room(&self) -> Option<Room> {
        serde_json::from_slice(&std::fs::read(room_file(&self.paths)).ok()?).ok()
    }

    /// Waits for its turn to turn it off, which who turns it on then gives up.
    async fn turn_to_end(&self) -> MutexGuard<'_, Listening> {
        self.offs.send_modify(|offs| *offs = offs.wrapping_add(1));
        self.turn.lock().await
    }

    /// Listens for the API, if it does not yet, and says at which port.
    fn listen<B: Backend>(&self, turn: &mut Listening, engine: &Arc<Engine<B>>) -> io::Result<u16> {
        if let Some((port, _)) = turn {
            return Ok(*port);
        }
        let ports = match self.port {
            Some(port) => port..=port,
            None => API_PORT..=API_PORT + OTHERS,
        };
        let taken = || match self.port {
            Some(port) => format!("port {port} is taken, which config.toml gives Kubernetes"),
            None => format!("ports {API_PORT} to {} are all taken", API_PORT + OTHERS),
        };
        let (port, listener) = ports
            .filter(|port| ports::is_unused(*port))
            .find_map(|port| {
                let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
                Some((port, ports::listen(address).ok()?))
            })
            .ok_or_else(|| io::Error::new(io::ErrorKind::AddrInUse, taken()))?;
        log!("Kubernetes answers at port {port}");
        let task = tokio::spawn(accept(listener, engine.clone()));
        *turn = Some((port, task));
        Ok(port)
    }

    /// Gives the user the way to the cluster.
    async fn give(&self, port: u16, credentials: Credentials) -> io::Result<()> {
        let (own, theirs) = (own_kubeconfig(&self.paths), self.kubeconfig.clone());
        let note = kubeconfig::note(&self.paths);
        blocking(move || {
            config::save(&own, &kubeconfig::alone(port, &credentials))?;
            kubeconfig::install(&theirs, &note, port, &credentials).map(drop)
        })
        .await
    }

    /// Takes it back: nobody is to wait for a cluster that is off.
    async fn take_back(&self) -> io::Result<()> {
        let (own, theirs) = (own_kubeconfig(&self.paths), self.kubeconfig.clone());
        let note = kubeconfig::note(&self.paths);
        blocking(move || {
            remove_file(&own)?;
            kubeconfig::remove(&theirs, &note)
        })
        .await
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}

/// Has the cluster run whenever the engine does, for as long as it is wanted.
pub async fn keep<B: Backend>(engine: Arc<Engine<B>>, here: Arc<Here>) {
    if room_file(&here.paths).exists() {
        engine.note_kubernetes(|now| now.cluster.kept = true);
    }
    if engine.kubernetes().borrow().wanted {
        // Before the engine runs: who asks for the API starts it.
        let mut turn = here.turn.lock().await;
        let port = here.listen(&mut turn, &engine);
        engine.note_kubernetes(|now| match port {
            Ok(port) => now.port = Some(port),
            Err(error) => now.trouble = Some(error.to_string()),
        });
    }
    let mut state = engine.state();
    loop {
        let run = state.wait_for(|state| *state == EngineState::Running).await;
        if run.map(drop).is_err() {
            return;
        }
        {
            let _activity = engine.activity();
            let mut offs = here.offs.subscribe();
            let mut turn = here.turn.lock().await;
            if engine.kubernetes().borrow().wanted
                && let Err(error) = bring_up(&engine, &here, &mut turn, &mut offs, |_| {}).await
            {
                // The agent says so too, if it was the cluster.
                log!("kubernetes: {error}");
            }
        }
        let stopped = state.wait_for(|state| *state == EngineState::Stopped).await;
        if stopped.map(drop).is_err() {
            return;
        }
    }
}

/// Turns the cluster on in the engine, and gives the user the way to it.
async fn bring_up<B: Backend>(
    engine: &Arc<Engine<B>>,
    here: &Here,
    turn: &mut Listening,
    offs: &mut watch::Receiver<u32>,
    mut tell: impl FnMut(Progress),
) -> io::Result<()> {
    let mut guest = engine.connect(STREAM_PORT).await?;
    let target = StreamTarget::Kubernetes {
        places: PLACES.iter().map(|place| (*place).to_owned()).collect(),
        rests: here.rests,
    };
    guest
        .write_all(&encode(&target).map_err(io::Error::other)?)
        .await?;
    let mut decoder = FrameDecoder::new();
    let mut buffer = [0; 4096];
    'told: loop {
        while let Some(progress) = decoder.next_message().map_err(io::Error::other)? {
            match progress {
                Progress::Done => break 'told,
                Progress::Failed { message } => return Err(io::Error::other(message)),
                progress => tell(progress),
            }
        }
        tokio::select! {
            read = guest.read(&mut buffer) => match read? {
                0 => return Err(io::Error::other(format!("the {HOST} stopped"))),
                read => decoder.push(&buffer[..read]),
            },
            _ = offs.changed() => return Err(io::Error::other("it was turned off meanwhile")),
        }
    }
    let given = async {
        let port = here.listen(turn, engine)?;
        engine.note_kubernetes(|now| now.port = Some(port));
        let mut agent = Agent::greet(engine.connect(AGENT_PORT).await?).await?;
        agent.send(&HostMessage::KubernetesCredentials).await?;
        match agent.next().await? {
            AgentMessage::Kubernetes { credentials } => here.give(port, credentials).await,
            AgentMessage::Error { message } => Err(io::Error::other(message)),
            _ => Err(io::Error::other("an unexpected answer")),
        }
    };
    // The cluster is on, and `kubectl` works with a file of its own at the least: what is
    // wrong with the user's is told, and no reason to turn it off.
    let trouble = given.await.err().map(|error| error.to_string());
    if let Some(trouble) = &trouble {
        log!("kubernetes: {trouble}");
    }
    engine.note_kubernetes(|now| now.trouble = trouble);
    if let Err(error) = look_at_the_room(engine, here).await {
        log!("kubernetes: what it takes on the disk: {error}");
    }
    Ok(())
}

/// Turns Kubernetes on for good, and tells the client how it goes. One that leaves gives it up.
pub async fn turn_on<B: Backend>(
    mut client: Stream,
    engine: &Arc<Engine<B>>,
    here: &Here,
) -> io::Result<()> {
    let _activity = engine.activity();
    let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
    let mut offs = here.offs.subscribe();
    let mut turn = here.turn.lock().await;
    let was_wanted = engine.kubernetes().borrow().wanted;
    // What it holds goes with it, and by that the agent knows that it is given up.
    let last = {
        let on = async {
            bring_up(engine, here, &mut turn, &mut offs, |progress| {
                let _ = tell.send(progress);
            })
            .await?;
            remember(engine, here, true).await
        };
        tokio::pin!(on);
        let mut more = [0];
        loop {
            tokio::select! {
                biased;
                Some(progress) = told.recv() => {
                    if send(&mut client, &ServerMessage::Progress { progress }).await.is_err() {
                        break None;
                    }
                }
                on = &mut on => break Some(match on {
                    Ok(()) => Progress::Done,
                    Err(error) => Progress::Failed { message: error.to_string() },
                }),
                read = client.read(&mut more) => {
                    if !matches!(read, Ok(1..)) {
                        break None;
                    }
                }
            }
        }
    };
    if last != Some(Progress::Done) && !was_wanted {
        // It is off, as before: also when only the settings could not be written.
        let off = off(engine, here, &mut turn, HostMessage::StopKubernetes).await;
        if let Err(error) = off {
            log!("kubernetes: {error}");
        }
    }
    match last {
        Some(progress) => send(&mut client, &ServerMessage::Progress { progress }).await,
        None => Ok(()),
    }
}

/// Turns it off for good. The cluster stays on the disk.
pub async fn turn_off<B: Backend>(engine: &Arc<Engine<B>>, here: &Here) -> io::Result<()> {
    let mut turn = here.turn_to_end().await;
    // First: whatever goes wrong after it, it does not come back.
    remember(engine, here, false).await?;
    off(engine, here, &mut turn, HostMessage::StopKubernetes).await?;
    if let Err(error) = look_at_the_room(engine, here).await {
        log!("kubernetes: what it takes on the disk: {error}");
    }
    Ok(())
}

/// What the cluster takes on the disk, now or, while the engine sleeps, when it was looked at
/// last.
pub async fn room<B: Backend>(engine: &Arc<Engine<B>>, here: &Here) -> io::Result<Option<Room>> {
    if !engine.kubernetes().borrow().cluster.kept {
        return Ok(None);
    }
    // Docker, which knows the images, may only be starting.
    let now = look_at_the_room(engine, here).await;
    match (now, here.last_room()) {
        (Ok(None) | Err(_), Some(last)) => Ok(Some(last)),
        (now, _) => now,
    }
}

/// Asks the agent, if there is one, and writes down what it says.
async fn look_at_the_room<B: Backend>(
    engine: &Arc<Engine<B>>,
    here: &Here,
) -> io::Result<Option<Room>> {
    let Some(stream) = engine.connect_up(AGENT_PORT).await? else {
        return Ok(None);
    };
    let mut agent = Agent::greet(stream).await?;
    agent.send(&HostMessage::KubernetesRoom).await?;
    match agent.next().await? {
        AgentMessage::KubernetesRoom(room) => {
            config::save(&room_file(&here.paths), &serde_json::to_string(&room)?)?;
            Ok(Some(room))
        }
        AgentMessage::Error { message } => Err(io::Error::other(message)),
        _ => Err(io::Error::other("an unexpected answer")),
    }
}

/// Turns it off for good, and deletes the cluster.
pub async fn delete<B: Backend>(engine: &Arc<Engine<B>>, here: &Here) -> io::Result<()> {
    let _activity = engine.activity();
    let mut turn = here.turn_to_end().await;
    remember(engine, here, false).await?;
    // It is on the engine's disk.
    engine.machine().await?;
    off(engine, here, &mut turn, HostMessage::DeleteKubernetes).await?;
    hidecore_client::terminal::withdraw_kubectl(&here.paths.data_dir)?;
    remove_file(&room_file(&here.paths))
}

async fn off<B: Backend>(
    engine: &Arc<Engine<B>>,
    here: &Here,
    turn: &mut Listening,
    message: HostMessage,
) -> io::Result<()> {
    if let Some((_, task)) = turn.take() {
        task.abort();
        let _ = task.await;
    }
    engine.note_kubernetes(|now| (now.port, now.trouble) = (None, None));
    let taken_back = here.take_back().await;
    if let Some(stream) = engine.connect_up(AGENT_PORT).await? {
        machines::answer(Agent::greet(stream).await?, message).await?;
    }
    taken_back
}

/// Writes down whether it is to be on.
async fn remember<B: Backend>(
    engine: &Arc<Engine<B>>,
    here: &Here,
    wanted: bool,
) -> io::Result<()> {
    if engine.kubernetes().borrow().wanted == wanted {
        return Ok(());
    }
    let paths = here.paths.clone();
    let change = config::Change::Kubernetes(wanted.then_some(true));
    let (before, now) = blocking(move || {
        let (_, before) = config::check(&paths)?;
        config::change(&paths, &change).map_err(io::Error::other)?;
        let (_, now) = config::check(&paths)?;
        Ok((before, now))
    })
    .await?;
    // It is as the file says without starting anew, unless something else waits for that.
    engine.config_is_now(&before, now);
    engine.note_kubernetes(|kubernetes| kubernetes.wanted = wanted);
    Ok(())
}

async fn accept<B: Backend>(listener: TcpListener, engine: Arc<Engine<B>>) {
    loop {
        match listener.accept().await {
            Ok((client, _)) => {
                let engine = engine.clone();
                tokio::spawn(async move {
                    let target = StreamTarget::KubernetesApi { looks: false };
                    if let Err(error) = ports::carry(client, Vec::new(), target, &engine).await {
                        log!("Kubernetes' API: {error}");
                    }
                });
            }
            Err(error) => {
                log!("Kubernetes' API: {error}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener as Blocking;
    use std::path::Path;

    use hidecore_platform::ipc;

    use super::*;
    use crate::engine::tests::FakeBackend;

    /// A port that nobody has.
    fn free_port() -> u16 {
        let listener = Blocking::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.local_addr().unwrap().port()
    }

    fn here(home: &Path, port: u16) -> Here {
        let paths = Paths::for_home(home);
        let usb = Arc::new(Ports::new(paths.clone(), Default::default()));
        Here::new(paths, Some(port), &IdleConfig::default(), usb)
    }

    fn text(file: &Path) -> String {
        std::fs::read_to_string(file).unwrap_or_default()
    }

    /// Turns it on as a client does, and says how it ended.
    async fn on(engine: &Arc<Engine<Arc<FakeBackend>>>, here: &Here) -> Progress {
        let (mut client, server) = ipc::pair().unwrap();
        let told = async {
            let mut decoder = FrameDecoder::new();
            let mut buffer = [0; 1024];
            loop {
                while let Some(message) = decoder.next_message().unwrap() {
                    match message {
                        ServerMessage::Progress {
                            progress: Progress::Step { .. },
                        } => {}
                        ServerMessage::Progress { progress } => return progress,
                        other => panic!("{other:?}"),
                    }
                }
                let read = client.read(&mut buffer).await.unwrap();
                assert_ne!(read, 0, "closed");
                decoder.push(&buffer[..read]);
            }
        };
        let (progress, turned) = tokio::join!(told, turn_on(server, engine, here));
        turned.unwrap();
        progress
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn on_gives_the_way_to_the_cluster_and_off_takes_it_back() {
        let home = tempfile::tempdir().unwrap();
        let port = free_port();
        let here = here(home.path(), port);
        std::fs::create_dir_all(&here.paths.data_dir).unwrap();
        let engine = Engine::new(Arc::new(FakeBackend::default()));

        assert_eq!(on(&engine, &here).await, Progress::Done);
        let status = engine.status().kubernetes;
        assert!(status.wanted && status.trouble.is_none(), "{status:?}");
        assert_eq!(status.port, Some(port));
        let server = format!("https://127.0.0.1:{port}");
        let usual = home.path().join(".kube/config");
        for file in [&own_kubeconfig(&here.paths), &usual] {
            assert!(text(file).contains(&server), "{}", file.display());
        }
        assert!(config::check(&here.paths).unwrap().0.kubernetes.enabled);
        assert!(!ports::is_unused(port), "nobody listens");

        turn_off(&engine, &here).await.unwrap();
        let status = engine.status().kubernetes;
        assert!(!status.wanted && status.port.is_none());
        assert!(!usual.parent().unwrap().exists() && !own_kubeconfig(&here.paths).exists());
        assert!(here.last_room().is_some());
        assert!(!config::check(&here.paths).unwrap().0.kubernetes.enabled);
        assert!(ports::is_unused(port), "somebody still listens");

        delete(&engine, &here).await.unwrap();
        let mut left = std::fs::read_dir(&here.paths.data_dir).unwrap();
        assert!(left.next().is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_port_that_is_taken_is_told_and_keeps_nobody_from_the_cluster() {
        let home = tempfile::tempdir().unwrap();
        let taken = Blocking::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = taken.local_addr().unwrap().port();
        let here = here(home.path(), port);
        std::fs::create_dir_all(&here.paths.data_dir).unwrap();
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        assert_eq!(on(&engine, &here).await, Progress::Done);
        let status = engine.status().kubernetes;
        let trouble = status.trouble.unwrap();
        assert!(
            trouble.contains(&format!("port {port} is taken")),
            "{trouble}"
        );
        assert!(status.wanted && status.port.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn one_that_was_wanted_comes_with_the_engine_and_its_port_before() {
        let home = tempfile::tempdir().unwrap();
        let port = free_port();
        let here = Arc::new(here(home.path(), port));
        std::fs::create_dir_all(&here.paths.data_dir).unwrap();
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        engine.note_kubernetes(|now| now.wanted = true);
        tokio::spawn(keep(engine.clone(), here.clone()));
        let mut kubernetes = engine.kubernetes();
        let listens = kubernetes.wait_for(|now| now.port == Some(port)).await;
        drop(listens.unwrap());
        assert_eq!(engine.status().state, EngineState::Stopped);
        assert!(!own_kubeconfig(&here.paths).exists());

        engine.machine().await.unwrap();
        while !own_kubeconfig(&here.paths).exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }
}
