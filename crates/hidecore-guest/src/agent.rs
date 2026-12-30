//! The agent proper: the guest system's PID 1, and the daemon's hands in
//! the guest. It starts the system ([`crate::init`]), the network and the
//! environments, then serves the daemon on vsock: requests on
//! [`AGENT_PORT`], streams on [`STREAM_PORT`].

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hidecore_core::asks::Answer;
use hidecore_core::files::{FileReply, Place, write_message};
use hidecore_core::guest::{
    AGENT_PORT, AgentMessage, GUEST_PROTOCOL_VERSION, HostMessage, KernelRecord, MAX_DATAGRAM,
    MemInfo, Protocol, STREAM_PORT, StreamTarget, datagram_header,
};
use hidecore_core::kubernetes::{API_PORT, Cluster, State};
use hidecore_core::machine::{Progress, Session};
use hidecore_core::protocol::{FrameDecoder, encode};
use hidecore_core::volumes::{VolumeJob, VolumeReply};
use hidecore_guest::snapshots::Asker;
use hidecore_guest::volumes::kept::{Volumes, has_stopped};
use hidecore_guest::{containers, files, volumes};
use rustix::process::getpid;
use rustix::system::uname;
use rustix::time::{ClockId, Timespec, clock_settime};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

use crate::builder::{self, Builders};
use crate::door::{Listener, Stream};
use crate::kubernetes::{self, Kubernetes};
use crate::machine::{self, All, DOWN_WITH_THE_VM, Given, Machines};
use crate::reaper::{Service, reaper, supervise};
use crate::windows::Windows;
use crate::{
    binfmt, costs, environment, events, hold, init, limits, network, ports, replaced, trust, usb,
    windows,
};

/// How long a connection to the cluster's API waits for one that is starting.
const API_PATIENCE: Duration = Duration::from_secs(60);

/// What the agent keeps between requests.
struct Agent {
    /// Programs it keeps running, stopped in reverse order at power off.
    services: Mutex<Vec<Service>>,
    /// Memory held by [`HostMessage::Allocate`] until [`HostMessage::Free`].
    held: Mutex<Vec<Vec<u8>>>,
    machines: Arc<Machines>,
    volumes: Arc<Volumes>,
    kubernetes: Arc<Kubernetes>,
    builders: Arc<Builders>,
    windows: Arc<Windows>,
}

pub fn main() -> ExitCode {
    limits::of_the_agent();
    let windows = match Windows::new() {
        Ok(windows) => Arc::new(windows),
        Err(error) => {
            log!("windows of Linux programs: {error}");
            return halt();
        }
    };
    let machines: Arc<Machines> = Arc::default();
    let agent = Arc::new(Agent {
        services: Mutex::default(),
        held: Mutex::default(),
        builders: Arc::new(Builders::new(machines.clone())),
        machines,
        volumes: Arc::default(),
        kubernetes: Arc::default(),
        windows,
    });
    if getpid().is_init() {
        start_system(&agent);
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            log!("no runtime: {error}");
            return halt();
        }
    };
    if let Err(error) = runtime.block_on(serve(agent)) {
        log!("{error}");
    }
    halt()
}

/// The system, its network and its environments. Failures are logged, not
/// fatal: the agent still answers, so the host can find out what went wrong.
fn start_system(agent: &Agent) {
    let data = match init::system() {
        Ok(system) => {
            match binfmt::register(system.rosetta) {
                Ok(names) if !names.is_empty() => {
                    log!("other architectures through {}", names.join(", "));
                }
                Ok(_) => {}
                Err(error) => log!("other architectures: {error}"),
            }
            system.data
        }
        Err(error) => {
            log!("system: {error}");
            false
        }
    };
    log!("system ready");
    let _ = reaper();
    if !init::boxed()
        && let Err(error) = agent.windows.prepare()
    {
        log!("windows of Linux programs: {error}");
    }
    let mut services = agent.services.lock().expect("never poisoned");
    services.extend(network::start());
    if let Err(error) = environment::prepare() {
        log!("environments: {error}");
    } else if data {
        if let Err(error) = hold::start() {
            log!("holding folders: {error}");
        }
        environment::recover_volumes();
        // Before Docker: once that answers, the machines are known too.
        if let Err(error) = agent.machines.load() {
            log!("machines: {error}");
        }
        if let Err(error) = agent.builders.load() {
            log!("builders: {error}");
        }
        services.push(supervise("docker environment", || {
            let mut command = Command::new(init::AGENT);
            command.args(["environment", "docker"]);
            command
        }));
        std::thread::spawn(|| {
            report_docker_up();
            // Not in the way of what the VM was woken for.
            std::thread::sleep(Duration::from_secs(60));
            init::trim_disks();
        });
        agent.kubernetes.look();
    }
}

/// Logs when the Docker engine first answers its API, with the time since
/// boot: the readiness the boot test waits for, and a measure of the cold
/// start. The socket listens well before the engine answers on it.
fn report_docker_up() {
    let socket = environment::docker_socket();
    let deadline = std::time::Instant::now() + Duration::from_secs(300);
    while std::time::Instant::now() < deadline {
        if docker_pings(&socket) {
            let uptime = fs::read_to_string("/proc/uptime").unwrap_or_default();
            let since_boot = uptime.split_whitespace().next().unwrap_or("?");
            log!("the Docker engine is up, {since_boot} s after boot");
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    log!("the Docker engine is not up after five minutes");
}

/// Whether the engine answers `GET /_ping` with 200.
fn docker_pings(socket: &Path) -> bool {
    use std::io::Read;
    let Ok(mut stream) = std::os::unix::net::UnixStream::connect(socket) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    if stream
        .write_all(b"GET /_ping HTTP/1.1\r\nHost: docker\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut status = [0; 12];
    stream.read_exact(&mut status).is_ok() && &status == b"HTTP/1.1 200"
}

/// PID 1 must never exit: the kernel would panic. Power off instead.
fn halt() -> ExitCode {
    if getpid().is_init() {
        init::power_off();
    }
    ExitCode::FAILURE
}

async fn serve(agent: Arc<Agent>) -> std::io::Result<()> {
    let requests = Listener::bind(AGENT_PORT)?;
    let streams = Listener::bind(STREAM_PORT)?;
    log!("listening on ports {AGENT_PORT} and {STREAM_PORT}");
    tokio::spawn(agent.machines.clone().look());
    let running = ports::watch();
    agent.kubernetes.follow(running.clone());
    tokio::spawn({
        let mut running = running.clone();
        async move {
            while running.changed().await.is_ok() {
                let mounted = running.borrow_and_update().mounted.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    hold::keep(mounted.iter().map(|mount| mount.source.as_str()));
                })
                .await;
            }
        }
    });
    tokio::spawn(follow_machines(
        agent.machines.watch(),
        agent.windows.clone(),
    ));
    tokio::spawn(start_again(agent.volumes.clone()));
    let for_streams = agent.clone();
    tokio::spawn(async move {
        loop {
            match streams.accept().await {
                Ok(stream) => {
                    let agent = for_streams.clone();
                    tokio::spawn(async move {
                        if let Err(error) = forward(stream, &agent).await {
                            log!("stream: {error}");
                        }
                    });
                }
                Err(error) => refused("streams", &error).await,
            }
        }
    });
    loop {
        let stream = match requests.accept().await {
            Ok(stream) => stream,
            Err(error) => {
                refused("requests", &error).await;
                continue;
            }
        };
        let agent = agent.clone();
        let running = running.clone();
        tokio::spawn(async move {
            if let Err(error) = connection(stream, agent, running).await {
                log!("connection: {error}");
            }
        });
    }
}

/// Starts the containers that were off for a volume when the engine ended the last time.
async fn start_again(volumes: Arc<Volumes>) {
    /// How often it is asked for, for half a minute each time.
    const TIMES: u32 = 10;

    if !has_stopped(&environment::volume_snapshots()) {
        return;
    }
    for _ in 0..TIMES {
        let engine = match engine().await {
            Ok(engine) => engine,
            Err(error) => {
                log!("containers that were off for a volume: {error}");
                continue;
            }
        };
        let started = tokio::task::spawn_blocking(move || volumes.start_again(&engine)).await;
        match started.map_err(std::io::Error::other) {
            Ok(Ok(said)) => said.iter().for_each(|said| log!("{said}")),
            Ok(Err(error)) | Err(error) => {
                log!("containers that were off for a volume: {error}");
            }
        }
        return;
    }
}

/// A connection could not be taken, for want of files or memory. It is still there: the
/// next look a moment later, when others may have ended. Never the agent's end, which is
/// the VM's.
async fn refused(what: &str, error: &std::io::Error) {
    log!("{what}: {error}");
    tokio::time::sleep(Duration::from_millis(100)).await;
}

/// One stream: its target, then bytes both ways until either side closes.
async fn forward(mut stream: Stream, agent: &Agent) -> std::io::Result<()> {
    let (machines, kubernetes) = (agent.machines.clone(), agent.kubernetes.clone());
    let (volumes_kept, windows) = (agent.volumes.clone(), agent.windows.clone());
    let mut decoder = FrameDecoder::new();
    let mut buffer = vec![0; 4096];
    let target = loop {
        if let Some(target) = decoder
            .next_message::<StreamTarget>()
            .map_err(std::io::Error::other)?
        {
            break target;
        }
        let read = AsyncReadExt::read(&mut stream, &mut buffer).await?;
        if read == 0 {
            return Ok(());
        }
        decoder.push(&buffer[..read]);
    };
    let early = decoder.into_remaining();
    match target {
        StreamTarget::Docker => {
            let docker = connect_docker().await?;
            hidecore_stream::relay(docker, early_first(early, stream)).await?;
        }
        StreamTarget::Port { port } => {
            let _using = use_the_cluster(&kubernetes, port).await;
            let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
            tcp.set_nodelay(true)?;
            hidecore_stream::relay(tcp, early_first(early, stream)).await?;
        }
        StreamTarget::Container { id, port } => {
            // The request may be what woke the VM.
            let found = match connect_docker().await {
                Ok(_) => containers::connect(&environment::docker_socket(), &id, port).await,
                Err(error) => Err(error),
            };
            let answer = match &found {
                Ok(_) => AgentMessage::Done,
                Err(error) => AgentMessage::Error {
                    message: error.to_string(),
                },
            };
            let frame = encode(&answer).map_err(std::io::Error::other)?;
            AsyncWriteExt::write_all(&mut stream, &frame).await?;
            AsyncWriteExt::flush(&mut stream).await?;
            if let Ok(container) = found {
                hidecore_stream::relay(container, early_first(early, stream)).await?;
            }
        }
        StreamTarget::UdpPort { port } => {
            let _using = use_the_cluster(&kubernetes, port).await;
            let udp = tokio::net::UdpSocket::bind(("127.0.0.1", 0)).await?;
            udp.connect(("127.0.0.1", port)).await?;
            relay_udp(stream, early, udp).await?;
        }
        StreamTarget::MachinePort {
            machine,
            port,
            protocol,
        } => match protocol {
            Protocol::Tcp => {
                let reach = move || machines.reach_tcp(&machine, port);
                let tcp = tokio::task::spawn_blocking(reach)
                    .await
                    .map_err(std::io::Error::other)??;
                tcp.set_nonblocking(true)?;
                let tcp = tokio::net::TcpStream::from_std(tcp)?;
                tcp.set_nodelay(true)?;
                hidecore_stream::relay(tcp, early_first(early, stream)).await?;
            }
            Protocol::Udp => {
                let reach = move || machines.reach_udp(&machine, port);
                let udp = tokio::task::spawn_blocking(reach)
                    .await
                    .map_err(std::io::Error::other)??;
                udp.set_nonblocking(true)?;
                let udp = tokio::net::UdpSocket::from_std(udp)?;
                relay_udp(stream, early, udp).await?;
            }
        },
        StreamTarget::MachinePages { machine, port } => {
            let reach = move || machines.reach_tcp(&machine, port);
            let found = tokio::task::spawn_blocking(reach)
                .await
                .map_err(std::io::Error::other)?;
            let answer = match &found {
                Ok(_) => AgentMessage::Done,
                Err(error) => AgentMessage::Error {
                    message: error.to_string(),
                },
            };
            let frame = encode(&answer).map_err(std::io::Error::other)?;
            AsyncWriteExt::write_all(&mut stream, &frame).await?;
            AsyncWriteExt::flush(&mut stream).await?;
            if let Ok(tcp) = found {
                tcp.set_nonblocking(true)?;
                let tcp = tokio::net::TcpStream::from_std(tcp)?;
                tcp.set_nodelay(true)?;
                hidecore_stream::relay(tcp, early_first(early, stream)).await?;
            }
        }
        StreamTarget::Files { place } => {
            let (ours, theirs) = tokio::net::UnixStream::pair()?;
            let reading = tokio::spawn(read_files(place, theirs));
            hidecore_stream::relay(ours, early_first(early, stream)).await?;
            reading.await.map_err(std::io::Error::other)??;
        }
        StreamTarget::Volume { job } => {
            let (ours, theirs) = tokio::net::UnixStream::pair()?;
            let copying = tokio::spawn(copy_volume(job, theirs));
            hidecore_stream::relay(ours, early_first(early, stream)).await?;
            copying.await.map_err(std::io::Error::other)??;
        }
        StreamTarget::NewMachine { machine } => {
            // The images are in Docker's containerd, which may be on its way.
            let make = move |up: std::io::Result<()>, say: &mut dyn FnMut(Progress), gone: &_| {
                up.and_then(|()| machines.make(&machine, say, gone))
            };
            tell_how_it_goes(stream, async { engine().await.map(drop) }, make).await?;
        }
        StreamTarget::MachineJob { job, room } => {
            let work = move |_, tell: &mut dyn FnMut(Progress), gone: &_| {
                machines.work(&job, &mut Asker { tell, gone, room })
            };
            tell_how_it_goes(stream, async { Ok(()) }, work).await?;
        }
        StreamTarget::SnapshotJob { job, room } => {
            let work = move |up: std::io::Result<()>, tell: &mut dyn FnMut(Progress), gone: &_| {
                up?;
                let engine = environment::engine()?;
                volumes_kept.work(&engine, &job, &mut Asker { tell, gone, room })
            };
            // The VM may have been woken for it.
            tell_how_it_goes(stream, async { engine().await.map(drop) }, work).await?;
        }
        StreamTarget::Session { session } => begin(stream, early, session, machines).await?,
        StreamTarget::Asked { id } => answer_ask(stream, early, id, machines).await?,
        StreamTarget::Ssh { machine } => begin_ssh(stream, early, machine, machines).await?,
        StreamTarget::Kubernetes { places, rests } => {
            carry_out(stream, async move |say, gone| {
                let gone = gone.notified();
                kubernetes.turn_on(places, rests, say, gone).await
            })
            .await?;
        }
        StreamTarget::KubernetesApi { looks } => {
            let using = kubernetes.used().await;
            let mut state = kubernetes.watch();
            // The request may be what woke the VM: the host turns the cluster on meanwhile.
            let on = state.wait_for(|cluster| cluster.state == State::On);
            let on = tokio::time::timeout(API_PATIENCE, on).await;
            on.map_err(std::io::Error::other)?
                .map_err(std::io::Error::other)?;
            let tcp = tokio::net::TcpStream::connect(("127.0.0.1", API_PORT)).await?;
            tcp.set_nodelay(true)?;
            // Who only looks sees nothing change while it stands still.
            let _using = (!looks).then_some(using);
            hidecore_stream::relay(tcp, early_first(early, stream)).await?;
        }
        StreamTarget::UsbThere { name } => {
            let answer = match usb::comes(&name).await {
                Ok(()) => AgentMessage::Done,
                Err(error) => AgentMessage::Error {
                    message: error.to_string(),
                },
            };
            let frame = encode(&answer).map_err(std::io::Error::other)?;
            AsyncWriteExt::write_all(&mut stream, &frame).await?;
            AsyncWriteExt::shutdown(&mut stream).await?;
        }
        StreamTarget::Service { address, port } => {
            let _using = kubernetes.used().await;
            let found = kubernetes::connect(address, port).await;
            let answer = match &found {
                Ok(_) => AgentMessage::Done,
                Err(error) => AgentMessage::Error {
                    message: error.to_string(),
                },
            };
            let frame = encode(&answer).map_err(std::io::Error::other)?;
            AsyncWriteExt::write_all(&mut stream, &frame).await?;
            AsyncWriteExt::flush(&mut stream).await?;
            if let Ok(service) = found {
                hidecore_stream::relay(service, early_first(early, stream)).await?;
            }
        }
        StreamTarget::PrepareBuilders => {
            let builders = agent.builders.clone();
            carry_out(stream, async move |say, gone| {
                builders.prepare(say, gone.notified()).await
            })
            .await?;
        }
        StreamTarget::Builder {
            whose,
            limits,
            reach,
        } => {
            // What it may reach depends on the network being there.
            network::ready().await;
            // The host sends nothing before our answer: whatever comes is its end, or wrong.
            let gone = async {
                let _ = AsyncReadExt::read(&mut stream, &mut [0]).await;
            };
            let connected = agent
                .builders
                .connect_in_turn(whose, limits, reach, gone)
                .await;
            let connected = match connected {
                Ok(None) => return Ok(()),
                Ok(Some((shared, using))) => builder::dial(&shared).await.map(|to| (to, using)),
                Err(error) => Err(error),
            };
            let answer = match &connected {
                Ok(_) => AgentMessage::Done,
                Err(error) => AgentMessage::Error {
                    message: error.to_string(),
                },
            };
            let frame = encode(&answer).map_err(std::io::Error::other)?;
            AsyncWriteExt::write_all(&mut stream, &frame).await?;
            AsyncWriteExt::flush(&mut stream).await?;
            if let Ok((builder, using)) = connected {
                let (ours, theirs) = tokio::net::UnixStream::pair()?;
                let calls = hidecore_grpc::gate::pass(theirs, builder, using);
                let calls = tokio::spawn(calls);
                let relayed = hidecore_stream::relay(ours, early_first(early, stream)).await;
                // With all that the other computer had begun.
                calls.abort();
                relayed?;
            }
        }
        StreamTarget::Desktop => {
            let shown = tokio::task::spawn_blocking(move || windows.show())
                .await
                .map_err(std::io::Error::other)?;
            let answer = match &shown {
                Ok(_) => AgentMessage::Done,
                Err(error) => AgentMessage::Error {
                    message: error.to_string(),
                },
            };
            let frame = encode(&answer).map_err(std::io::Error::other)?;
            AsyncWriteExt::write_all(&mut stream, &frame).await?;
            AsyncWriteExt::flush(&mut stream).await?;
            if let Ok((_shown, windows)) = shown {
                windows.set_nonblocking(true)?;
                let windows = tokio::net::UnixStream::from_std(windows)?;
                hidecore_stream::relay(windows, early_first(early, stream)).await?;
            }
        }
        StreamTarget::UsbSerial { speed, name } => {
            let attached = tokio::task::spawn_blocking(move || usb::attach(speed, &name))
                .await
                .map_err(std::io::Error::other)?;
            let answer = match &attached {
                Ok(_) => AgentMessage::Done,
                Err(error) => AgentMessage::Error {
                    message: error.to_string(),
                },
            };
            let frame = encode(&answer).map_err(std::io::Error::other)?;
            AsyncWriteExt::write_all(&mut stream, &frame).await?;
            AsyncWriteExt::flush(&mut stream).await?;
            if let Ok((device, ours)) = attached {
                // Whichever ends first: the kernel lets go of the device as our end is closed.
                tokio::select! {
                    ended = hidecore_stream::relay(ours, early_first(early, stream)) => ended?,
                    error = device.keep_name() => return Err(error),
                }
            }
        }
    }
    Ok(())
}

/// Keeps the cluster going while somebody is connected to `port`, if that may be a service's.
async fn use_the_cluster(kubernetes: &Arc<Kubernetes>, port: u16) -> Option<kubernetes::Use> {
    if !kubernetes::is_of_a_service(port) {
        return None;
    }
    Some(kubernetes.used().await)
}

/// Who is told how it goes.
type Say = Box<dyn FnMut(Progress) + Send>;

/// Does what the host asked for and says how it goes. Whoever asked leaves to give it up.
async fn carry_out<W, F>(stream: Stream, work: W) -> std::io::Result<()>
where
    W: FnOnce(Say, Arc<tokio::sync::Notify>) -> F + Send + 'static,
    F: Future<Output = std::io::Result<()>> + Send,
{
    let (mut reader, mut writer) = tokio::io::split(stream);
    let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
    let gone = Arc::new(tokio::sync::Notify::new());
    let working = tokio::spawn({
        let gone = gone.clone();
        async move {
            let telling = tell.clone();
            let say = Box::new(move |progress| {
                let _ = telling.send(progress);
            });
            let _ = tell.send(match work(say, gone).await {
                Ok(()) => Progress::Done,
                Err(error) => Progress::Failed {
                    message: error.to_string(),
                },
            });
        }
    });
    let result = carry_progress(&mut reader, &mut writer, &mut told).await;
    // Kept for one that comes to wait a moment later.
    gone.notify_one();
    let _ = working.await;
    result
}

/// Passes on what is told, until there is no more of it or the host leaves.
async fn carry_progress(
    reader: &mut (impl tokio::io::AsyncRead + Unpin),
    writer: &mut (impl tokio::io::AsyncWrite + Unpin),
    told: &mut tokio::sync::mpsc::UnboundedReceiver<Progress>,
) -> std::io::Result<()> {
    let mut more = [0];
    loop {
        tokio::select! {
            progress = told.recv() => {
                let Some(progress) = progress else { return Ok(()) };
                let frame = encode(&progress).map_err(std::io::Error::other)?;
                writer.write_all(&frame).await?;
            }
            read = reader.read(&mut more) => {
                if !matches!(read, Ok(1..)) {
                    return Ok(());
                }
            }
        }
    }
}

/// Does what takes a while, once `first` is over, and says how it goes. Whoever asked leaves
/// to give it up.
async fn tell_how_it_goes(
    stream: Stream,
    first: impl Future<Output = std::io::Result<()>> + Send + 'static,
    work: impl FnOnce(
        std::io::Result<()>,
        &mut dyn FnMut(Progress),
        &Arc<AtomicBool>,
    ) -> std::io::Result<()>
    + Send
    + 'static,
) -> std::io::Result<()> {
    let (mut reader, mut writer) = tokio::io::split(stream);
    let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
    let gone = Arc::new(AtomicBool::new(false));
    let making = tokio::spawn({
        let gone = gone.clone();
        async move {
            let ready = first.await;
            let _ = tokio::task::spawn_blocking(move || {
                let mut say = |progress| {
                    let _ = tell.send(progress);
                };
                let went = work(ready, &mut say, &gone);
                say(match went {
                    Ok(()) => Progress::Done,
                    Err(error) => Progress::Failed {
                        message: error.to_string(),
                    },
                });
            })
            .await;
        }
    });
    let result = carry_progress(&mut reader, &mut writer, &mut told).await;
    gone.store(true, Ordering::SeqCst);
    let _ = making.await;
    result
}

/// Runs a program in a machine, for as long as it and whoever asked are there.
async fn begin(
    mut stream: Stream,
    early: Vec<u8>,
    session: Session,
    machines: Arc<Machines>,
) -> std::io::Result<()> {
    let begun = tokio::task::spawn_blocking(move || machines.session(&session))
        .await
        .map_err(std::io::Error::other)?;
    let answer = match &begun {
        Ok(_) => AgentMessage::Done,
        Err(error) => AgentMessage::Error {
            message: error.to_string(),
        },
    };
    let frame = encode(&answer).map_err(std::io::Error::other)?;
    AsyncWriteExt::write_all(&mut stream, &frame).await?;
    AsyncWriteExt::flush(&mut stream).await?;
    let Ok(begun) = begun else { return Ok(()) };
    let (ours, theirs) = tokio::net::UnixStream::pair()?;
    let theirs = theirs.into_std()?;
    theirs.set_nonblocking(false)?;
    let carrying = tokio::task::spawn_blocking(move || begun.carry(theirs));
    let relayed = hidecore_stream::relay(ours, early_first(early, stream)).await;
    // The program may have ended with the client gone, or the other way round.
    let _ = carrying.await;
    relayed
}

/// Tells the host what machines ask of it, until it leaves.
async fn pass_asks(
    mut stream: Stream,
    mut asks: tokio::sync::mpsc::UnboundedReceiver<AgentMessage>,
) -> std::io::Result<()> {
    let mut more = [0];
    loop {
        tokio::select! {
            ask = asks.recv() => {
                // Another connection of the host's took over.
                let Some(ask) = ask else { return Ok(()) };
                let frame = encode(&ask).map_err(std::io::Error::other)?;
                AsyncWriteExt::write_all(&mut stream, &frame).await?;
                AsyncWriteExt::flush(&mut stream).await?;
            }
            read = AsyncReadExt::read(&mut stream, &mut more) => {
                return match read? {
                    0 => Ok(()),
                    _ => Err(std::io::Error::other("a request after asks")),
                };
            }
        }
    }
}

/// Joins the host to a program in a machine that asked it for something.
async fn answer_ask(
    mut stream: Stream,
    early: Vec<u8>,
    id: u64,
    machines: Arc<Machines>,
) -> std::io::Result<()> {
    // Nobody waits any more: closing says so.
    let Some(waiting) = machines.asks.take(id) else {
        return Ok(());
    };
    let mut decoder = FrameDecoder::new();
    decoder.push(&early);
    let mut buffer = vec![0; 4096];
    let answer: Answer = loop {
        if let Some(answer) = decoder.next_message().map_err(std::io::Error::other)? {
            break answer;
        }
        match AsyncReadExt::read(&mut stream, &mut buffer).await? {
            0 => return Ok(()),
            read => decoder.push(&buffer[..read]),
        }
    };
    let program = waiting.program.try_clone()?;
    program.set_nonblocking(true)?;
    let mut program = tokio::net::UnixStream::from_std(program)?;
    let frame = encode(&answer).map_err(std::io::Error::other)?;
    AsyncWriteExt::write_all(&mut program, &frame).await?;
    if waiting.goes_on && answer == Answer::Done {
        let rest = early_first(decoder.into_remaining(), stream);
        hidecore_stream::relay(program, rest).await?;
    }
    Ok(())
}

/// Starts an SSH server in a machine and carries its connection to the end.
async fn begin_ssh(
    mut stream: Stream,
    early: Vec<u8>,
    machine: String,
    machines: Arc<Machines>,
) -> std::io::Result<()> {
    let begun = tokio::task::spawn_blocking(move || machines.ssh(&machine))
        .await
        .map_err(std::io::Error::other)?;
    let answer = match &begun {
        Ok(_) => AgentMessage::Done,
        Err(error) => AgentMessage::Error {
            message: error.to_string(),
        },
    };
    let frame = encode(&answer).map_err(std::io::Error::other)?;
    AsyncWriteExt::write_all(&mut stream, &frame).await?;
    AsyncWriteExt::flush(&mut stream).await?;
    let Ok((connection, server)) = begun else {
        return Ok(());
    };
    connection.set_nonblocking(true)?;
    let connection = tokio::net::UnixStream::from_std(connection)?;
    let relayed = hidecore_stream::relay(connection, early_first(early, stream)).await;
    // Its connection is closed now, so it ends.
    let _ = tokio::task::spawn_blocking(move || server.end()).await;
    relayed
}

/// Opens a place and answers what the app asks about its files, until it
/// leaves (ADR 0020).
async fn read_files(place: Place, stream: tokio::net::UnixStream) -> std::io::Result<()> {
    let stream = stream.into_std()?;
    stream.set_nonblocking(false)?;
    // A copy may be what woke the VM: the environment is there once its engine
    // listens.
    let opened = if let Place::Machine { name } = &place {
        machine::files(name)
    } else {
        match engine().await {
            Ok(engine) => engine.open(&place).await,
            Err(error) => Err(error),
        }
    };
    let opened = match opened {
        Ok(opened) => opened,
        Err(error) => {
            let message = error.to_string();
            return write_message(&mut &stream, &FileReply::Error { message });
        }
    };
    // Disks and a reader that takes its time: off the runtime.
    let (opened, result) = tokio::task::spawn_blocking(move || {
        let result = files::serve(&opened.tree, &stream);
        (opened, result)
    })
    .await
    .map_err(std::io::Error::other)?;
    opened.close().await;
    match result {
        // The app left in the middle of an answer.
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}

/// Copies a volume for the app (ADR 0044), which may have woken the VM for it.
async fn copy_volume(job: VolumeJob, stream: tokio::net::UnixStream) -> std::io::Result<()> {
    let stream = stream.into_std()?;
    stream.set_nonblocking(false)?;
    match engine().await {
        Ok(engine) => volumes::serve(&engine, job, stream).await,
        Err(error) => {
            let message = error.to_string();
            write_message(&mut &stream, &VolumeReply::Error { message })
        }
    }
}

/// The stream, with what came right behind its first frame put back.
fn early_first(
    early: Vec<u8>,
    stream: Stream,
) -> impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin {
    let (reader, writer) = tokio::io::split(stream);
    tokio::io::join(std::io::Cursor::new(early).chain(reader), writer)
}

/// One Mac client's datagrams to and from a UDP port, until the host
/// closes the stream (it does when the client has been quiet a while).
async fn relay_udp(
    stream: Stream,
    early: Vec<u8>,
    udp: tokio::net::UdpSocket,
) -> std::io::Result<()> {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = std::io::Cursor::new(early).chain(reader);
    let to_port = async {
        let mut datagram = vec![0; MAX_DATAGRAM];
        loop {
            let mut header = [0; 2];
            match reader.read_exact(&mut header).await {
                Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Ok(());
                }
                result => result?,
            };
            let len = usize::from(u16::from_be_bytes(header));
            reader.read_exact(&mut datagram[..len]).await?;
            // A port nobody listens on refuses: the datagram is lost, as on
            // a network, and the next may find a listener.
            let _ = udp.send(&datagram[..len]).await;
        }
    };
    let from_port = async {
        let mut datagram = vec![0; MAX_DATAGRAM];
        loop {
            let len = match udp.recv(&mut datagram).await {
                Ok(len) => len,
                Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => continue,
                Err(error) => return Err::<(), _>(error),
            };
            writer.write_all(&datagram_header(len)).await?;
            writer.write_all(&datagram[..len]).await?;
        }
    };
    tokio::select! {
        result = to_port => result,
        result = from_port => result,
    }
}

/// The Docker engine's socket, waiting for the engine and the network: right
/// after boot, the first client arrives before they are up.
async fn connect_docker() -> std::io::Result<tokio::net::UnixStream> {
    network::ready().await;
    connect(&environment::docker_socket()).await
}

/// The Docker environment's engine, once its containerd answers too: Docker
/// takes connections before it starts it.
pub async fn engine() -> std::io::Result<hidecore_guest::places::Engine> {
    connect_docker().await?;
    let engine = environment::engine()?;
    connect(&engine.containerd).await?;
    Ok(engine)
}

/// [`engine`], on a thread of the runtime that may wait.
fn wait_for_engine() -> std::io::Result<hidecore_guest::places::Engine> {
    tokio::runtime::Handle::current().block_on(engine())
}

/// Connects to one of the Docker engine's sockets, waiting up to half a minute
/// for it.
async fn connect(socket: &Path) -> std::io::Result<tokio::net::UnixStream> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        match tokio::net::UnixStream::connect(socket).await {
            Ok(stream) => return Ok(stream),
            Err(error) if tokio::time::Instant::now() > deadline => {
                return Err(std::io::Error::other(format!(
                    "the Docker engine is not up: {error}"
                )));
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
}

async fn connection(
    mut stream: Stream,
    agent: Arc<Agent>,
    running: watch::Receiver<ports::Running>,
) -> std::io::Result<()> {
    let mut decoder = FrameDecoder::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = AsyncReadExt::read(&mut stream, &mut buffer).await?;
        if read == 0 {
            return Ok(());
        }
        decoder.push(&buffer[..read]);
        loop {
            let message = match decoder.next_message::<HostMessage>() {
                Ok(Some(message)) => message,
                Ok(None) => break,
                Err(error) => return Err(std::io::Error::other(error)),
            };
            if message == HostMessage::Asks {
                return pass_asks(stream, agent.machines.asks.follow()).await;
            }
            if message == HostMessage::Subscribe {
                let cluster = agent.kubernetes.watch();
                let (machines, windows) = (agent.machines.watch(), agent.windows.watch());
                return feed(stream, running, machines, cluster, windows).await;
            }
            let power_off = message == HostMessage::PowerOff;
            let reply = if let Some(answer) = of_kubernetes(&message, &agent).await {
                answer.unwrap_or_else(|error| AgentMessage::Error {
                    message: error.to_string(),
                })
            } else if power_off {
                // Stopping the environments takes time: off the runtime.
                let agent = agent.clone();
                tokio::task::spawn_blocking(move || stop_services(&agent))
                    .await
                    .map_err(std::io::Error::other)?;
                AgentMessage::Done
            } else {
                let agent = agent.clone();
                let running = running.clone();
                tokio::task::spawn_blocking(move || handle(message, &agent, &running))
                    .await
                    .map_err(std::io::Error::other)?
                    .unwrap_or_else(|error| AgentMessage::Error {
                        message: error.to_string(),
                    })
            };
            let frame = encode(&reply).map_err(std::io::Error::other)?;
            AsyncWriteExt::write_all(&mut stream, &frame).await?;
            AsyncWriteExt::flush(&mut stream).await?;
            if power_off {
                // Give the reply a moment to leave before the machine stops.
                tokio::time::sleep(Duration::from_millis(50)).await;
                init::power_off();
            }
        }
    }
}

/// Does what `message` asks of the cluster, if that takes the runtime.
async fn of_kubernetes(
    message: &HostMessage,
    agent: &Agent,
) -> Option<std::io::Result<AgentMessage>> {
    let done = |()| AgentMessage::Done;
    Some(match message {
        HostMessage::DeleteBuilders => agent.builders.delete_all().await.map(done),
        HostMessage::StopKubernetes => agent.kubernetes.turn_off().await.map(done),
        HostMessage::DeleteKubernetes => agent.kubernetes.delete().await.map(done),
        HostMessage::KubernetesRoom => {
            let room = agent.kubernetes.room().await;
            room.map(AgentMessage::KubernetesRoom)
        }
        _ => return None,
    })
}

/// A subscription: what runs now and after every change, until the host
/// hangs up.
async fn feed(
    mut stream: Stream,
    mut running: watch::Receiver<ports::Running>,
    mut machines: watch::Receiver<All>,
    mut cluster: watch::Receiver<Cluster>,
    mut windows: watch::Receiver<windows::Now>,
) -> std::io::Result<()> {
    loop {
        let current = running.borrow_and_update().clone();
        let mut all = machines.borrow_and_update().clone();
        let shown = windows.borrow_and_update().clone();
        for machine in &mut all.machines {
            machine.windows = shown.machines.get(&machine.name).copied().unwrap_or(0);
        }
        let kubernetes = Cluster {
            pods: current.pods,
            ..cluster.borrow_and_update().clone()
        };
        // Pods that stand still do not run.
        let still = if kubernetes.paused { current.system } else { 0 };
        let message = AgentMessage::Containers {
            docker: current.docker,
            running: current.containers.saturating_sub(still),
            ports: current.ports,
            mounts: (current.mounts.into_iter().chain(all.watched.files)).collect(),
            sites: current.sites,
            folders: all.watched.folders.into_iter().collect(),
            machines: all.machines,
            trouble: all.trouble,
            kubernetes,
            windows: shown.windows,
        };
        let frame = encode(&message).map_err(std::io::Error::other)?;
        AsyncWriteExt::write_all(&mut stream, &frame).await?;
        let changed = tokio::select! {
            changed = running.changed() => changed,
            changed = machines.changed() => changed,
            changed = cluster.changed() => changed,
            changed = windows.changed() => changed,
        };
        if changed.is_err() {
            return Ok(());
        }
    }
}

/// Has the sockets for windows go by the machines that may open some.
async fn follow_machines(mut machines: watch::Receiver<All>, windows: Arc<Windows>) {
    loop {
        let all = machines.borrow_and_update().machines.clone();
        let may = all.into_iter().filter(|machine| machine.choices.windows);
        windows.of_machines(may.map(|machine| machine.name));
        if machines.changed().await.is_err() {
            return;
        }
    }
}

/// Stops every service, the last started first: the environments before the
/// network.
fn stop_services(agent: &Agent) {
    agent.volumes.close();
    // It works on Docker, so it goes first.
    agent.kubernetes.stop_with_the_engine();
    let services = std::mem::take(&mut *agent.services.lock().expect("never poisoned"));
    std::thread::scope(|scope| {
        // The machines meanwhile: they need nothing of Docker's.
        let machines = scope.spawn(|| agent.machines.stop_all(DOWN_WITH_THE_VM));
        scope.spawn(|| agent.builders.stop_all());
        for (index, service) in services.iter().enumerate().rev() {
            if index == 0 {
                // The network, which the machines may say goodbye through.
                let _ = machines.join();
                service.stop(Duration::from_secs(5));
                return;
            }
            // Docker gives its containers 15 s; the host waits 20 s in all.
            service.stop(Duration::from_secs(15));
        }
    });
}

fn handle(
    message: HostMessage,
    agent: &Agent,
    running: &watch::Receiver<ports::Running>,
) -> std::io::Result<AgentMessage> {
    Ok(match message {
        HostMessage::Hello { version } => {
            if version != GUEST_PROTOCOL_VERSION {
                return Ok(AgentMessage::Error {
                    message: format!(
                        "the host speaks protocol {version}, this agent {GUEST_PROTOCOL_VERSION}"
                    ),
                });
            }
            AgentMessage::Hello {
                version: GUEST_PROTOCOL_VERSION,
                kernel: uname().release().to_string_lossy().into_owned(),
                uptime_ms: uptime_ms()?,
            }
        }
        HostMessage::FileChanges { paths } => {
            let mounted = running.borrow().mounted.clone();
            // First: who hears of a change reads the file at once.
            replaced::follow(&paths, &mounted);
            hold::follow(&paths);
            events::raise(&paths)?;
            AgentMessage::Done
        }
        HostMessage::StartMachine {
            name,
            shares,
            hidden,
            key,
        } => {
            let given = Given {
                shares,
                hidden,
                key,
            };
            agent.machines.start(&name, given)?;
            AgentMessage::Done
        }
        HostMessage::SetMachine { name, choices } => {
            agent.machines.choose(&name, choices)?;
            AgentMessage::Done
        }
        HostMessage::StopMachine { name, asleep: true } => {
            agent.machines.put_to_sleep(&name)?;
            AgentMessage::Done
        }
        HostMessage::StopMachine { name, .. } => {
            agent.machines.stop(&name)?;
            AgentMessage::Done
        }
        HostMessage::DeleteMachine { name } => {
            agent.machines.delete(&name)?;
            AgentMessage::Done
        }
        HostMessage::MeasureMachine { name } => {
            AgentMessage::Measured(agent.machines.measure(&name)?)
        }
        HostMessage::Builders => AgentMessage::Builders(agent.builders.look()?),
        HostMessage::StopBuilder { whose } => {
            agent.builders.stop(&whose);
            AgentMessage::Done
        }
        HostMessage::DeleteBuilder { whose } => {
            agent.builders.delete(&whose)?;
            AgentMessage::Done
        }
        HostMessage::ForgetSnapshot { name, snapshot } => {
            agent.machines.forget(&name, &snapshot)?;
            AgentMessage::Done
        }
        HostMessage::KeptVolumes => AgentMessage::KeptVolumes {
            volumes: agent.volumes.all(&wait_for_engine()?)?,
        },
        HostMessage::VolumeSizes => AgentMessage::VolumeSizes {
            sizes: agent.volumes.sizes(&wait_for_engine()?)?,
        },
        HostMessage::VolumeNow { volume } => {
            let now = agent.volumes.now(&wait_for_engine()?, &volume)?;
            AgentMessage::VolumeNow(Box::new(now))
        }
        HostMessage::ForgetVolumeSnapshot { volume, snapshot } => {
            agent
                .volumes
                .forget(&wait_for_engine()?, &volume, &snapshot)?;
            AgentMessage::Done
        }
        HostMessage::Ping => AgentMessage::Pong,
        HostMessage::Costs => AgentMessage::Costs(costs::look()?),
        HostMessage::MemInfo => {
            AgentMessage::MemInfo(MemInfo::parse(&fs::read_to_string("/proc/meminfo")?))
        }
        // The computer's own.
        HostMessage::SetClock { .. } if init::boxed() => AgentMessage::Done,
        HostMessage::SetClock { secs, nanos } => {
            let time = Timespec {
                tv_sec: i64::try_from(secs).map_err(std::io::Error::other)?,
                tv_nsec: nanos.into(),
            };
            clock_settime(ClockId::Realtime, time)?;
            AgentMessage::Done
        }
        HostMessage::Allocate { mib } => {
            let mut block = vec![0u8; usize::try_from(mib << 20).map_err(std::io::Error::other)?];
            // Fill it with noise, as real programs leave data behind: zeros
            // would let the host compress it to nothing and hide the cost.
            let mut state = 0x9e37_79b9_7f4a_7c15_u64;
            for word in block.as_chunks_mut::<8>().0 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                *word = state.to_le_bytes();
            }
            agent.held.lock().expect("never poisoned").push(block);
            AgentMessage::Done
        }
        HostMessage::Free => {
            let mut held = agent.held.lock().expect("never poisoned");
            held.clear();
            held.shrink_to_fit();
            AgentMessage::Done
        }
        HostMessage::Trust {
            certificates,
            registries,
        } => {
            trust::give(&certificates, &registries)?;
            AgentMessage::Done
        }
        HostMessage::DropCaches => {
            rustix::fs::sync();
            fs::write("/proc/sys/vm/drop_caches", "3")?;
            AgentMessage::Done
        }
        HostMessage::WriteFile { path, mib } => {
            write_file(Path::new(&path), mib)?;
            AgentMessage::Done
        }
        HostMessage::Remove { path } => {
            fs::remove_file(&path)?;
            rustix::fs::sync();
            AgentMessage::Done
        }
        HostMessage::AreThere { paths } => {
            let engine = environment::engine()?;
            let paths = paths.into_iter();
            AgentMessage::Missing {
                paths: paths.filter(|path| engine.is_missing(path)).collect(),
            }
        }
        HostMessage::SetWindows { on } => {
            agent.windows.set(on)?;
            AgentMessage::Done
        }
        HostMessage::KubernetesCredentials => AgentMessage::Kubernetes {
            credentials: agent.kubernetes.credentials()?,
        },
        HostMessage::KernelLog => AgentMessage::KernelLog {
            records: kernel_log()?,
        },
        HostMessage::Run { argv } => {
            let (program, args) = argv
                .split_first()
                .ok_or_else(|| std::io::Error::other("nothing to run"))?;
            let (exit, stdout, stderr) = reaper().output(Command::new(program).args(args))?;
            AgentMessage::Output {
                code: exit.code,
                stdout,
                stderr,
            }
        }
        // Answered by `connection`: they stop the machine or the cluster, or turn the
        // connection into a feed.
        HostMessage::PowerOff
        | HostMessage::Subscribe
        | HostMessage::Asks
        | HostMessage::DeleteBuilders
        | HostMessage::StopKubernetes
        | HostMessage::KubernetesRoom
        | HostMessage::DeleteKubernetes => AgentMessage::Done,
    })
}

/// Reads the kernel's log buffer from `/dev/kmsg`, one record per read,
/// without waiting for new ones.
fn kernel_log() -> std::io::Result<Vec<KernelRecord>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    let mut kmsg = fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open("/dev/kmsg")?;
    let mut records = Vec::new();
    let mut buffer = vec![0u8; 8192];
    loop {
        match kmsg.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                if let Some(record) = KernelRecord::parse(&String::from_utf8_lossy(&buffer[..read]))
                {
                    records.push(record);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
            // The oldest records were overwritten while reading: go on.
            Err(error) if error.raw_os_error() == Some(rustix::io::Errno::PIPE.raw_os_error()) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(records)
}

fn uptime_ms() -> std::io::Result<u64> {
    let text = fs::read_to_string("/proc/uptime")?;
    let seconds: f64 = text
        .split_whitespace()
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| std::io::Error::other("unreadable /proc/uptime"))?;
    Ok((seconds * 1000.0) as u64)
}

/// Writes `mib` MiB of non-zero data (so nothing can skip it as a hole) and
/// waits until it is on the disk.
fn write_file(path: &Path, mib: u64) -> std::io::Result<()> {
    let chunk: Vec<u8> = (0..1 << 20).map(|i| (i % 251) as u8 + 1).collect();
    let mut file = fs::File::create(path)?;
    for _ in 0..mib {
        file.write_all(&chunk)?;
    }
    file.sync_all()
}
