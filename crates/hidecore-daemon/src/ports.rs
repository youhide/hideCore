//! Published ports: for every port the containers publish, the Mac listens
//! on the same number and carries each connection to the guest over vsock.
//!
//! The agent feeds the list ([`HostMessage::Subscribe`]) while the engine
//! runs. A port is heard on `127.0.0.1` and `::1`, or on every interface
//! when the container asked for an address.
//!
//! macOS keeps the ports below 1024 of `127.0.0.1` for root, but not those of
//! every address together. A private one is heard there, on a socket that is
//! held to the loopback interface, and what was not sent to a loopback
//! address is turned away.
//!
//! A port a machine listens on comes to `127.0.0.1` and `::1` in the same way
//! (ADR 0023, 5), unless something on the Mac has the number: a container
//! publishes one because it was asked to, a machine only happens to use it.
//!
//! So do the ports of Kubernetes' services (ADR 0038): on `127.0.0.1` and `::1`, whatever a
//! service says, by the port that each node has for them, which answers on the engine's
//! loopback. Of one number a container's goes first, then a service's, then a machine's.
//!
//! UDP has no connections: each client address on the Mac gets its own
//! stream to the guest, which carries its datagrams both ways and closes
//! after [`UDP_IDLE`] without any.

use std::collections::HashMap;
use std::convert::Infallible;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hidecore_core::guest::{
    AGENT_PORT, AgentMessage, Exposure, HostMessage, MAX_DATAGRAM, Protocol, PublishedPort,
    STREAM_PORT, StreamTarget, datagram_header,
};
use hidecore_core::kubernetes::PortHere;
use hidecore_core::machine::Machine;
use hidecore_core::model::{EngineState, Lost, LostPort};
use hidecore_core::protocol::{FrameDecoder, encode};
use socket2::{Domain, Socket, Type};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;

/// How long a UDP client may be quiet before its stream closes.
const UDP_IDLE: Duration = Duration::from_secs(120);

/// How often a port is tried again that something else had.
const AGAIN: Duration = Duration::from_secs(5);

use crate::agent::Agent;
use crate::cluster::ways::Wanted;
use crate::engine::{Backend, Engine};
use crate::files::Mounts;
use crate::machines::{ForMachines, start_kept};
use crate::os;
use crate::web::Web;

/// Keeps the Mac's listeners in step with the guest's published ports, for
/// as long as the daemon runs.
/// `host` is for the machines it starts when the VM does, and `services` are the ports that
/// Kubernetes' services are to have.
pub async fn forward<B: Backend>(
    engine: Arc<Engine<B>>,
    web: Option<Arc<Web>>,
    host: Arc<ForMachines>,
    mut services: watch::Receiver<Vec<Wanted>>,
) {
    let mut state = engine.state();
    let mut listeners = Listeners {
        open: HashMap::new(),
        failed: HashMap::new(),
        web,
    };
    loop {
        if *state.borrow_and_update() == EngineState::Running {
            if let Err(error) = follow(&engine, &mut listeners, &host, &mut services).await {
                log!("published ports: {error}");
            }
            listeners.update(&engine, &[], &[], &mut []).await;
            if let Some(web) = &listeners.web {
                web.silent();
            }
            // Still running: the feed broke, not the guest. Try again.
            if *state.borrow() == EngineState::Running {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                continue;
            }
        }
        if state.changed().await.is_err() {
            return;
        }
    }
}

/// One subscription, until the guest goes away.
async fn follow<B: Backend>(
    engine: &Arc<Engine<B>>,
    listeners: &mut Listeners,
    host: &Arc<ForMachines>,
    services: &mut watch::Receiver<Vec<Wanted>>,
) -> io::Result<()> {
    let mut first = true;
    let Some(stream) = engine.connect_running(AGENT_PORT).await? else {
        return Ok(());
    };
    let mut agent = Agent::greet(stream).await?;
    agent.send(&HostMessage::Subscribe).await?;
    if let Some(web) = &listeners.web {
        web.hearing();
    }
    let (mut ports, mut machines) = (Vec::new(), Vec::new());
    loop {
        // The wait for the feed is never dropped halfway through a message.
        let next = agent.next();
        tokio::pin!(next);
        let message = loop {
            tokio::select! {
                message = &mut next => break message,
                () = tokio::time::sleep(AGAIN), if !listeners.failed.is_empty() => {}
                Ok(()) = services.changed() => {}
            }
            let wanted = services.borrow_and_update().clone();
            listeners
                .update(engine, &ports, &wanted, &mut machines)
                .await;
            engine.note_machines(machines.clone());
        };
        match message {
            Ok(AgentMessage::Containers {
                docker,
                running,
                ports: published,
                mounts: mounted,
                sites,
                folders,
                machines: all,
                trouble,
                kubernetes,
                windows,
            }) => {
                if kubernetes.paused && !engine.kubernetes().borrow().cluster.paused {
                    engine.note_still_pods(running);
                }
                engine.note_kubernetes(|now| now.cluster = kubernetes);
                (ports, machines) = (published, all);
                engine.only_machines(&machines);
                if std::mem::take(&mut first) {
                    let (engine, host) = (engine.clone(), host.clone());
                    tokio::spawn(start_kept(engine, machines.clone(), host));
                }
                engine.note_machines_trouble(trouble);
                engine.note_containers(running, Mounts { mounted, folders });
                engine.note_windows(Some(windows));
                // While it stops, its containers do too: the last picture
                // before that says what comes back.
                if let Some(web) = &listeners.web
                    && *engine.state().borrow() != EngineState::Stopping
                {
                    web.update(sites.clone());
                }
                engine.note_sites(sites);
                let wanted = services.borrow_and_update().clone();
                listeners
                    .update(engine, &ports, &wanted, &mut machines)
                    .await;
                engine.note_machines(machines.clone());
                engine.note_busy(docker);
            }
            Ok(other) => return Err(io::Error::other(format!("unexpected {other:?}"))),
            // The guest powered off.
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(error),
        }
    }
}

/// A port on the Mac and where in the guest it leads.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Way {
    port: PublishedPort,
    whose: Whose,
}

/// Those that go first come first.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Whose {
    /// Containers publish it.
    Containers,
    /// A service of Kubernetes, by its ID, for which `node` has it in the engine.
    Service { id: String, node: u16 },
    /// The machine that listens on it.
    Machine(String),
}

impl Whose {
    fn goes_before(&self, other: &Self) -> bool {
        let turn = |whose: &Self| match whose {
            Self::Containers => 0,
            Self::Service { .. } => 1,
            Self::Machine(_) => 2,
        };
        turn(self) < turn(other)
    }
}

impl Way {
    fn target(&self) -> StreamTarget {
        let PublishedPort { port, protocol, .. } = self.port;
        let port = match &self.whose {
            Whose::Machine(machine) => {
                return StreamTarget::MachinePort {
                    machine: machine.clone(),
                    port,
                    protocol,
                };
            }
            Whose::Service { node, .. } => *node,
            Whose::Containers => port,
        };
        match protocol {
            Protocol::Tcp => StreamTarget::Port { port },
            Protocol::Udp => StreamTarget::UdpPort { port },
        }
    }
}

struct Listeners {
    /// It has a port of its own, and hands over what is not for it.
    web: Option<Arc<Web>>,
    open: HashMap<Way, Vec<Listening>>,
    /// Those that could not be opened, or not on every address, to try again and
    /// to say so once.
    failed: HashMap<Way, Missing>,
}

/// Listens on an address, until it is closed.
struct Listening {
    task: JoinHandle<()>,
    /// Hears the end of whatever still has its socket.
    held: mpsc::Receiver<Infallible>,
}

impl Listening {
    fn start<F: Future<Output = ()> + Send + 'static>(
        listen: impl FnOnce(mpsc::Sender<Infallible>) -> F,
    ) -> Self {
        let (holds, held) = mpsc::channel(1);
        let task = tokio::spawn(listen(holds));
        Self { task, held }
    }

    /// Returns once the port is anybody's.
    async fn closed(mut self) {
        self.task.abort();
        let _ = self.task.await;
        let _ = self.held.recv().await;
    }
}

/// Where a port could not be opened.
struct Missing {
    addresses: Vec<SocketAddr>,
    why: Lost,
}

impl Listeners {
    /// Listens on what is published, on what services have and on what the machines listen
    /// on, and on nothing else. Marks the machines' ports that others have.
    async fn update<B: Backend>(
        &mut self,
        engine: &Arc<Engine<B>>,
        ports: &[PublishedPort],
        services: &[Wanted],
        machines: &mut [Machine],
    ) {
        let web = self.web.clone();
        let doors: Vec<_> = web.iter().flat_map(|web| web.doors()).collect();
        let is_shared = |port: &PublishedPort| {
            port.protocol == Protocol::Tcp && doors.iter().any(|door| door.port == port.port)
        };
        // What was asked for goes first.
        let published = ports.iter().filter(|port| !is_shared(port));
        let mut wanted: Vec<Way> = published
            .map(|port| Way {
                port: *port,
                whose: Whose::Containers,
            })
            .collect();
        wanted.extend(services.iter().filter_map(way_of));
        for machine in &*machines {
            wanted.extend(machine.ports.iter().map(|port| Way {
                port: PublishedPort {
                    port: port.port,
                    protocol: port.protocol,
                    exposure: Exposure::Loopback,
                },
                whose: Whose::Machine(machine.name.clone()),
            }));
        }
        // The names have some of them (ADR 0021), and pass on what is not for a
        // name: to the container that publishes it, or else to a service or a machine.
        let mut behind_names = Vec::new();
        for door in &doors {
            let is_its = |port: &PublishedPort| is_shared(port) && port.port == door.port;
            let published = ports.iter().filter(|port| is_its(port));
            let published = published.max_by_key(|port| port.exposure).map(|port| Way {
                port: *port,
                whose: Whose::Containers,
            });
            // Services come before machines there.
            let mut others = wanted.iter();
            let way = published.or_else(|| others.find(|way| is_its(&way.port)).cloned());
            door.publish(way.as_ref().map(|way| (way.port.exposure, way.target())));
            behind_names.extend(way);
        }
        wanted.retain(|way| !is_shared(&way.port));
        self.failed.retain(|way, _| wanted.contains(way));
        let mut closing = Vec::new();
        self.open.retain(|way, tasks| {
            // A container's port takes it from a machine, and so on.
            let takes = |other: &Way| {
                same_number(&other.port, &way.port) && other.whose.goes_before(&way.whose)
            };
            let keep = wanted.contains(way) && !wanted.iter().any(takes);
            if !keep {
                closing.append(tasks);
            }
            keep
        });
        // The number may be wanted again below, and is theirs until they end.
        futures::future::join_all(closing.into_iter().map(Listening::closed)).await;
        for way in &wanted {
            let is_open = self.open.contains_key(way);
            let before = self.failed.remove(way);
            if is_open && before.is_none() {
                continue;
            }
            let again = before.is_some();
            let addresses =
                before.map_or_else(|| addresses(&way.port).into(), |missing| missing.addresses);
            let ours = self
                .open
                .keys()
                .any(|other| other != way && same_number(&other.port, &way.port));
            let is_had = match way.whose {
                Whose::Containers => false,
                // macOS and Windows would give us the loopback of a program that listens on every
                // address: that program was there first, and nobody asked for its port by hand.
                Whose::Service { .. } | Whose::Machine(_) => ours || !is_free(way.port),
            };
            if !is_open && is_had {
                if !again {
                    let whose = match way.whose {
                        Whose::Machine(_) => "machine",
                        _ => "service",
                    };
                    log!("port {} of a {whose}: something else has it", way.port.port);
                }
                let why = Lost::Taken;
                self.failed.insert(way.clone(), Missing { addresses, why });
                continue;
            }
            let (tasks, missing) = open(way, &addresses, is_open, engine, !again);
            if !tasks.is_empty() {
                self.open.entry(way.clone()).or_default().extend(tasks);
            }
            if let Some(missing) = missing {
                self.failed.insert(way.clone(), missing);
            }
        }
        engine.note_lost_ports(self.lost());
        let services = services.iter().map(|one| PortHere {
            lost: self.why_not(one, &behind_names),
            ..one.port.clone()
        });
        let services: Vec<_> = services.collect();
        engine.note_kubernetes(|now| now.ports = services);
        for machine in machines {
            for port in &mut machine.ports {
                port.taken = !self.open.keys().chain(&behind_names).any(|way| {
                    matches!(&way.whose, Whose::Machine(name) if *name == machine.name)
                        && (way.port.port, way.port.protocol) == (port.port, port.protocol)
                });
            }
        }
    }
}

impl Listeners {
    /// The containers' ports among those that could not be opened. A machine's
    /// are marked in the machine.
    fn lost(&self) -> Vec<LostPort> {
        let containers = self.failed.iter();
        let containers = containers.filter(|(way, _)| way.whose == Whose::Containers);
        let mut lost: Vec<_> = containers
            .map(|(way, missing)| LostPort {
                port: way.port.port,
                protocol: way.port.protocol,
                why: missing.why.clone(),
            })
            .collect();
        lost.sort_by_key(|lost| (lost.port, lost.protocol));
        lost.dedup_by_key(|lost| (lost.port, lost.protocol));
        lost
    }
}

impl Listeners {
    /// Why a service does not have one of its ports. `behind_names` have those that are the
    /// names' too.
    fn why_not(&self, wanted: &Wanted, behind_names: &[Way]) -> Option<Lost> {
        let Some(way) = way_of(wanted) else {
            return Some(Lost::Other {
                error: "the service is told to have no port on its node \
                        (allocateLoadBalancerNodePorts), and hideCore reaches it by that"
                    .to_owned(),
            });
        };
        if behind_names.contains(&way) {
            return None;
        }
        match self.failed.get(&way) {
            Some(missing) => Some(missing.why.clone()),
            None if self.open.contains_key(&way) => None,
            // The names' port, which leads to another.
            None => Some(Lost::Taken),
        }
    }
}

/// To nobody but this computer, whatever the service says.
fn way_of(wanted: &Wanted) -> Option<Way> {
    Some(Way {
        port: PublishedPort {
            port: wanted.port.here,
            protocol: wanted.port.protocol,
            exposure: Exposure::Loopback,
        },
        whose: Whose::Service {
            id: wanted.port.service.clone(),
            node: wanted.node?,
        },
    })
}

fn same_number(one: &PublishedPort, other: &PublishedPort) -> bool {
    (one.port, one.protocol) == (other.port, other.protocol)
}

/// Listens for one port on `addresses`, as far as it can, and says where it could
/// not. `is_open` is whether it is on another address already.
fn open<B: Backend>(
    way: &Way,
    addresses: &[SocketAddr],
    is_open: bool,
    engine: &Arc<Engine<B>>,
    say: bool,
) -> (Vec<Listening>, Option<Missing>) {
    let mut tasks = Vec::new();
    let mut errors = Vec::new();
    for &address in addresses {
        let task = match way.port.protocol {
            Protocol::Tcp => listen(address).map(|listener| {
                Listening::start(|_| accept(listener, way.clone(), engine.clone()))
            }),
            Protocol::Udp => bind_udp(address).map(|socket| {
                Listening::start(|holds| {
                    let socket = Held {
                        socket,
                        _holds: holds,
                    };
                    receive(socket, way.clone(), engine.clone())
                })
            }),
        };
        match task {
            Ok(task) => tasks.push(task),
            Err(error) => {
                if say {
                    log!("cannot listen on {address}: {error}");
                }
                errors.push((address, error));
            }
        }
    }
    let missing = missing(errors, is_open || !tasks.is_empty());
    (tasks, missing)
}

/// What the errors of a port mean. A computer without IPv6 has none of its
/// addresses to give, which is no loss where the port is open on another.
fn missing(errors: Vec<(SocketAddr, io::Error)>, is_open: bool) -> Option<Missing> {
    let why = |error: &io::Error| match error.kind() {
        io::ErrorKind::AddrInUse => Lost::Taken,
        io::ErrorKind::PermissionDenied => Lost::Kept,
        _ => Lost::Other {
            error: error.to_string(),
        },
    };
    let mut missing: Vec<_> = errors
        .iter()
        .map(|(address, error)| (*address, why(error)))
        .collect();
    let known = missing
        .iter()
        .position(|(_, why)| !matches!(why, Lost::Other { .. }));
    if known.is_some() || is_open {
        missing.retain(|(_, why)| !matches!(why, Lost::Other { .. }));
    }
    let why = missing.first()?.1.clone();
    let addresses = missing.into_iter().map(|(address, _)| address).collect();
    Some(Missing { addresses, why })
}

/// Whether nothing on this computer has a TCP port, on no address.
pub fn is_unused(port: u16) -> bool {
    is_free(PublishedPort {
        port,
        protocol: Protocol::Tcp,
        exposure: Exposure::Loopback,
    })
}

/// Whether nothing on this computer has a port. Of two sockets that listen, one
/// on every address and one on the loopback, macOS and Windows let both be, and give the
/// connections to the second: so both have to be asked for before.
fn is_free(port: PublishedPort) -> bool {
    if port.protocol == Protocol::Udp
        && let Some(has) = os::has_udp(port.port)
    {
        return !has;
    }
    let kind = match port.protocol {
        Protocol::Tcp => Type::STREAM,
        Protocol::Udp => Type::DGRAM,
    };
    let bind = |address: SocketAddr| {
        let socket = Socket::new(Domain::for_address(address), kind, None)?;
        if address.is_ipv6() {
            socket.set_only_v6(true)?;
        }
        if port.protocol == Protocol::Tcp {
            os::claim(&socket)?;
        }
        socket.bind(&address.into())
    };
    // A computer without IPv6 has other errors, and nothing there either.
    let unused = |address| {
        let bound: io::Result<()> = bind(address);
        !bound.is_err_and(|error| error.kind() == io::ErrorKind::AddrInUse)
    };
    [Exposure::Everywhere, Exposure::Loopback]
        .into_iter()
        .flat_map(|exposure| addresses(&PublishedPort { exposure, ..port }))
        .all(unused)
}

fn addresses(port: &PublishedPort) -> [SocketAddr; 2] {
    match port.exposure {
        Exposure::Loopback => [
            SocketAddr::from((Ipv4Addr::LOCALHOST, port.port)),
            SocketAddr::from((Ipv6Addr::LOCALHOST, port.port)),
        ],
        Exposure::Everywhere => [
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, port.port)),
            SocketAddr::from((Ipv6Addr::UNSPECIFIED, port.port)),
        ],
    }
}

/// A socket on one address. IPv6 sockets take only IPv6, so the IPv4 one
/// beside them can bind the same port.
fn bind(address: SocketAddr, kind: Type) -> io::Result<Socket> {
    let socket = Socket::new(Domain::for_address(address), kind, None)?;
    if address.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    if kind == Type::STREAM {
        os::claim(&socket)?;
    }
    socket.set_nonblocking(true)?;
    #[cfg(target_os = "macos")]
    if address.ip().is_loopback() && address.port() < 1024 {
        let loopback = nix::net::if_::if_nametoindex("lo0")?;
        let loopback = std::num::NonZeroU32::new(loopback);
        let everywhere: std::net::IpAddr = if address.is_ipv4() {
            socket.bind_device_by_index_v4(loopback)?;
            Ipv4Addr::UNSPECIFIED.into()
        } else {
            socket.bind_device_by_index_v6(loopback)?;
            Ipv6Addr::UNSPECIFIED.into()
        };
        socket.bind(&SocketAddr::from((everywhere, address.port())).into())?;
        return Ok(socket);
    }
    socket.bind(&address.into())?;
    Ok(socket)
}

pub(crate) fn listen(address: SocketAddr) -> io::Result<TcpListener> {
    let socket = bind(address, Type::STREAM)?;
    socket.listen(1024)?;
    TcpListener::from_std(socket.into())
}

async fn accept<B: Backend>(listener: TcpListener, way: Way, engine: Arc<Engine<B>>) {
    let PublishedPort { port, exposure, .. } = way.port;
    loop {
        match listener.accept().await {
            Ok((client, _)) if exposure == Exposure::Loopback && !came_to_loopback(&client) => {}
            Ok((client, _)) => {
                let (engine, way) = (engine.clone(), way.clone());
                tokio::spawn(async move {
                    if let Err(error) = carry(client, Vec::new(), way.target(), &engine).await {
                        log!("port {port}: {error}");
                    }
                });
            }
            Err(error) => {
                log!("port {port}: {error}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

/// Whether the client called a loopback address, not another of the Mac's.
pub(crate) fn came_to_loopback(client: &TcpStream) -> bool {
    client
        .local_addr()
        .is_ok_and(|address| address.ip().is_loopback())
}

/// Carries a connection to a port in the guest. `early` was read from it
/// already.
pub async fn carry<B: Backend>(
    client: TcpStream,
    early: Vec<u8>,
    target: StreamTarget,
    engine: &Arc<Engine<B>>,
) -> io::Result<()> {
    let _activity = engine.activity();
    client.set_nodelay(true)?;
    let mut guest = engine.connect(STREAM_PORT).await?;
    guest
        .write_all(&encode(&target).map_err(io::Error::other)?)
        .await?;
    finished(hidecore_stream::relay(with_early(early, client), guest).await)
}

/// Asks the agent for a stream of which it says first whether there is one. The guest's end of a
/// tunnel ([`hidecore_stream`]), or why not.
pub async fn ask_for(
    mut guest: impl AsyncRead + AsyncWrite + Unpin,
    target: StreamTarget,
) -> io::Result<Result<impl AsyncRead + AsyncWrite + Unpin, String>> {
    guest
        .write_all(&encode(&target).map_err(io::Error::other)?)
        .await?;
    let mut decoder = FrameDecoder::new();
    let mut buffer = [0; 4096];
    let answer = loop {
        if let Some(answer) = decoder.next_message().map_err(io::Error::other)? {
            break answer;
        }
        match guest.read(&mut buffer).await? {
            0 => {
                break AgentMessage::Error {
                    message: "hideCore stopped".into(),
                };
            }
            read => decoder.push(&buffer[..read]),
        }
    };
    Ok(match answer {
        AgentMessage::Error { message } => Err(message),
        _ => Ok(with_early(decoder.into_remaining(), guest)),
    })
}

/// A stream with bytes put back that were read from it.
pub fn with_early(
    early: Vec<u8>,
    stream: impl AsyncRead + AsyncWrite + Unpin,
) -> impl AsyncRead + AsyncWrite + Unpin {
    let (reader, writer) = tokio::io::split(stream);
    tokio::io::join(io::Cursor::new(early).chain(reader), writer)
}

/// The end of a connection: a client that just leaves is no error.
pub fn finished(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
            ) =>
        {
            Ok(())
        }
        result => result,
    }
}

fn bind_udp(address: SocketAddr) -> io::Result<UdpSocket> {
    UdpSocket::from_std(bind(address, Type::DGRAM)?.into())
}

/// The port is somebody else's again only when all have let go of this.
struct Held {
    // The first to go.
    socket: UdpSocket,
    _holds: mpsc::Sender<Infallible>,
}

type Flows = Arc<Mutex<HashMap<SocketAddr, mpsc::Sender<Vec<u8>>>>>;

/// Datagrams from the Mac's clients on one address, each client to its own
/// stream, which ends with this.
async fn receive<B: Backend>(socket: Held, way: Way, engine: Arc<Engine<B>>) {
    let PublishedPort { port, exposure, .. } = way.port;
    let socket = Arc::new(socket);
    let flows: Flows = Arc::default();
    let mut tasks = JoinSet::new();
    let mut datagram = vec![0; MAX_DATAGRAM];
    loop {
        let (len, client) = match socket.socket.recv_from(&mut datagram).await {
            Ok(received) => received,
            Err(error) => {
                log!("UDP port {port}: {error}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        // Only from a loopback address does anyone reach one.
        if exposure == Exposure::Loopback && !client.ip().is_loopback() {
            continue;
        }
        let existing = flows.lock().expect("never poisoned").get(&client).cloned();
        let sender = match existing {
            Some(sender) if !sender.is_closed() => sender,
            _ => {
                // Room for a burst; beyond it datagrams are dropped, as a
                // busy network would.
                let (sender, receiver) = mpsc::channel(256);
                flows
                    .lock()
                    .expect("never poisoned")
                    .insert(client, sender.clone());
                let (socket, flows, engine) = (socket.clone(), flows.clone(), engine.clone());
                let target = way.target();
                // Those that are over are only forgotten.
                while tasks.try_join_next().is_some() {}
                tasks.spawn(async move {
                    if let Err(error) =
                        flow(receiver, &socket.socket, client, target, &engine).await
                    {
                        log!("UDP port {port}, {client}: {error}");
                    }
                    flows.lock().expect("never poisoned").remove(&client);
                });
                sender
            }
        };
        let _ = sender.try_send(datagram[..len].to_vec());
    }
}

/// One client's stream to the guest.
async fn flow<B: Backend>(
    mut outgoing: mpsc::Receiver<Vec<u8>>,
    socket: &UdpSocket,
    client: SocketAddr,
    target: StreamTarget,
    engine: &Arc<Engine<B>>,
) -> io::Result<()> {
    let _activity = engine.activity();
    let mut guest = engine.connect(STREAM_PORT).await?;
    guest
        .write_all(&encode(&target).map_err(io::Error::other)?)
        .await?;
    exchange(guest, &mut outgoing, socket, client).await
}

/// Carries a client's datagrams both ways, until neither side has sent anything
/// for [`UDP_IDLE`].
async fn exchange(
    guest: impl AsyncRead + AsyncWrite,
    outgoing: &mut mpsc::Receiver<Vec<u8>>,
    socket: &UdpSocket,
    client: SocketAddr,
) -> io::Result<()> {
    let (mut reader, mut writer) = tokio::io::split(guest);
    let last = Mutex::new(Instant::now());
    let sent = || *last.lock().expect("never poisoned") = Instant::now();
    // Each loop runs to its end: neither is cancelled halfway through a
    // datagram.
    let replies = async {
        let mut datagram = vec![0; MAX_DATAGRAM];
        loop {
            let mut header = [0; 2];
            reader.read_exact(&mut header).await?;
            let len = usize::from(u16::from_be_bytes(header));
            reader.read_exact(&mut datagram[..len]).await?;
            socket.send_to(&datagram[..len], client).await?;
            sent();
        }
    };
    let requests = async {
        loop {
            // Only what is left of it: a reply that came since then has it begin anew.
            let end = *last.lock().expect("never poisoned") + UDP_IDLE;
            match tokio::time::timeout_at(end, outgoing.recv()).await {
                Ok(Some(bytes)) => {
                    writer.write_all(&datagram_header(bytes.len())).await?;
                    writer.write_all(&bytes).await?;
                    sent();
                }
                Ok(None) => return Ok(()),
                Err(_) => {
                    if last.lock().expect("never poisoned").elapsed() >= UDP_IDLE {
                        return Ok(());
                    }
                }
            }
        }
    };
    tokio::select! {
        result = replies => result,
        result = requests => result,
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// Low ports are the point, so this wants two that nobody uses here.
    #[tokio::test]
    async fn a_low_port_is_heard_on_the_loopback_only() {
        for address in ["127.0.0.1:1021", "[::1]:1021"] {
            let address: SocketAddr = address.parse().unwrap();
            let listener = listen(address).unwrap();
            let _client = TcpStream::connect(address).await.unwrap();
            assert!(came_to_loopback(&listener.accept().await.unwrap().0));

            let socket = bind_udp(address).unwrap();
            let client = UdpSocket::bind((address.ip(), 0)).await.unwrap();
            client.send_to(b"hello", address).await.unwrap();
            let mut datagram = [0; 8];
            let (len, from) = socket.recv_from(&mut datagram).await.unwrap();
            assert_eq!((len, from.ip()), (5, address.ip()));
            // The answer comes from the address that was asked.
            socket.send_to(b"hello", from).await.unwrap();
            assert_eq!(client.recv_from(&mut datagram).await.unwrap(), (5, address));
        }

        // The Mac's own address in its network, if it is in one. No packet
        // leaves: connecting a UDP socket only chooses a route.
        let probe = UdpSocket::bind("0.0.0.0:0").await.unwrap();
        if probe.connect("192.0.2.1:9").await.is_ok() {
            let outside = SocketAddr::new(probe.local_addr().unwrap().ip(), 1022);
            let listener = listen("127.0.0.1:1022".parse().unwrap()).unwrap();
            if let Ok(_client) = TcpStream::connect(outside).await {
                assert!(!came_to_loopback(&listener.accept().await.unwrap().0));
            }
        }
    }

    #[test]
    fn a_port_is_free_once_its_listener_is_gone() {
        for address in ["0.0.0.0:0", "127.0.0.1:0"] {
            // The system may give the port to a connection of another test as soon as it is
            // free, so one that stays taken says nothing. All of them would.
            let comes_free = (0..3).any(|_| comes_free(address));
            assert!(comes_free, "{address}");
        }
    }

    /// Whether the port of a listener at `address` is free again when that is gone.
    fn comes_free(address: &str) -> bool {
        let listener = std::net::TcpListener::bind(address).expect("listens");
        let port = PublishedPort {
            port: listener.local_addr().expect("has an address").port(),
            protocol: Protocol::Tcp,
            exposure: Exposure::Loopback,
        };
        assert!(!is_free(port), "{address}");
        // It hangs up first, so its side of the connection lingers.
        let client = std::net::TcpStream::connect(("127.0.0.1", port.port)).expect("connects");
        drop(listener.accept().expect("accepts"));
        drop(client);
        drop(listener);
        // A program that another test starts has a copy of the listener for a moment.
        // What lingers of the connection stays for longer than this waits.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !is_free(port) {
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        true
    }
}

#[cfg(all(test, windows))]
mod held {
    use super::*;

    /// Two programs may have one port on Windows if both say so, and the second gets the
    /// connections.
    #[tokio::test]
    async fn a_port_of_ours_is_nobody_elses() {
        let listener = listen("127.0.0.1:0".parse().unwrap()).unwrap();
        let address = listener.local_addr().unwrap();
        let other = Socket::new(Domain::IPV4, Type::STREAM, None).unwrap();
        other.set_reuse_address(true).unwrap();
        assert!(other.bind(&address.into()).is_err());
        let port = PublishedPort {
            port: address.port(),
            protocol: Protocol::Tcp,
            exposure: Exposure::Loopback,
        };
        assert!(!is_free(port));
        drop(listener);
        assert!(is_free(port));
    }

    #[tokio::test]
    async fn a_udp_port_is_looked_up() {
        for address in ["127.0.0.1:0", "[::1]:0"] {
            let socket = bind_udp(address.parse().unwrap()).unwrap();
            let port = PublishedPort {
                port: socket.local_addr().unwrap().port(),
                protocol: Protocol::Udp,
                exposure: Exposure::Loopback,
            };
            assert!(!is_free(port), "{address}");
            drop(socket);
            assert!(is_free(port), "{address}");
        }
    }
}

#[cfg(test)]
mod quiet {
    use super::*;

    /// How long a client's stream is there with one datagram, which is answered after that
    /// time. The clock is the test's.
    async fn lasts(after: Duration) -> Duration {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let client = client.local_addr().unwrap();
        let (guest, mut program) = tokio::io::duplex(64);
        let (sender, mut outgoing) = mpsc::channel(1);
        sender.send(b"x".to_vec()).await.unwrap();
        let begun = Instant::now();
        let answers = async {
            let mut datagram = [0; 3];
            program.read_exact(&mut datagram).await.unwrap();
            tokio::time::sleep(after).await;
            program.write_all(&datagram).await.unwrap();
            std::future::pending::<()>().await;
        };
        tokio::select! {
            ended = exchange(guest, &mut outgoing, &socket, client) => ended.unwrap(),
            () = answers => {}
        }
        begun.elapsed()
    }

    #[tokio::test(start_paused = true)]
    async fn a_stream_ends_once_after_the_last_datagram() {
        for after in [0, 1, 5, 100_000].map(Duration::from_millis) {
            let more = lasts(after).await - after;
            let little = Duration::from_millis(10);
            assert!(more >= UDP_IDLE && more < UDP_IDLE + little, "{more:?}");
        }
    }
}

#[cfg(test)]
mod lost {
    use super::*;

    fn errors(kinds: &[(&str, io::ErrorKind)]) -> Vec<(SocketAddr, io::Error)> {
        let one = |(address, kind): &(&str, io::ErrorKind)| {
            (address.parse().expect("an address"), (*kind).into())
        };
        kinds.iter().map(one).collect()
    }

    #[test]
    fn why_a_port_is_not_there() {
        use io::ErrorKind::{AddrInUse, AddrNotAvailable, PermissionDenied};
        let (four, six) = ("127.0.0.1:80", "[::1]:80");
        // It answers on the other, and the clients of this one reach nobody.
        let half = missing(errors(&[(four, AddrInUse)]), true).expect("missing");
        assert_eq!(half.why, Lost::Taken);
        assert_eq!(half.addresses, [four.parse().unwrap()]);
        // No IPv6 here.
        assert!(missing(errors(&[(six, AddrNotAvailable)]), true).is_none());
        let both = errors(&[(six, AddrNotAvailable), (four, PermissionDenied)]);
        let both = missing(both, false).expect("missing");
        assert_eq!((both.why, both.addresses.len()), (Lost::Kept, 1));
        let neither = missing(errors(&[(four, AddrNotAvailable)]), false);
        assert!(matches!(neither.expect("missing").why, Lost::Other { .. }));
        assert!(missing(Vec::new(), true).is_none());
    }
}
