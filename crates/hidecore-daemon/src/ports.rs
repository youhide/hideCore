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
//! UDP has no connections: each client address on the Mac gets its own
//! stream to the guest, which carries its datagrams both ways and closes
//! after [`UDP_IDLE`] without any.

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hidecore_core::guest::{
    AGENT_PORT, AgentMessage, Exposure, HostMessage, MAX_DATAGRAM, Protocol, PublishedPort,
    STREAM_PORT, StreamTarget, datagram_header,
};
use hidecore_core::model::EngineState;
use hidecore_core::protocol::encode;
use socket2::{Domain, Socket, Type};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// How long a UDP client may be quiet before its stream closes.
const UDP_IDLE: Duration = Duration::from_secs(120);

use crate::agent::Agent;
use crate::engine::{Backend, Engine};
use crate::web::Web;

/// Keeps the Mac's listeners in step with the guest's published ports, for
/// as long as the daemon runs.
pub async fn forward<B: Backend>(engine: Arc<Engine<B>>, web: Option<Arc<Web>>) {
    let mut state = engine.state();
    let mut listeners = Listeners {
        open: HashMap::new(),
        web,
    };
    loop {
        if *state.borrow_and_update() == EngineState::Running {
            if let Err(error) = follow(&engine, &mut listeners).await {
                log!("published ports: {error}");
            }
            listeners.update(&engine, &[]);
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
async fn follow<B: Backend>(engine: &Arc<Engine<B>>, listeners: &mut Listeners) -> io::Result<()> {
    let Some(stream) = engine.connect_running(AGENT_PORT).await? else {
        return Ok(());
    };
    let mut agent = Agent::greet(stream).await?;
    agent.send(&HostMessage::Subscribe).await?;
    if let Some(web) = &listeners.web {
        web.hearing();
    }
    loop {
        match agent.next().await {
            Ok(AgentMessage::Containers {
                running,
                ports,
                mounts,
                sites,
                machines,
            }) => {
                engine.note_containers(running, mounts);
                engine.note_machines(machines);
                // While it stops, its containers do too: the last picture
                // before that says what comes back.
                if let Some(web) = &listeners.web
                    && *engine.state().borrow() != EngineState::Stopping
                {
                    web.update(sites);
                }
                listeners.update(engine, &ports);
            }
            Ok(other) => return Err(io::Error::other(format!("unexpected {other:?}"))),
            // The guest powered off.
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(error),
        }
    }
}

struct Listeners {
    /// It has a port of its own, and hands over what is not for it.
    web: Option<Arc<Web>>,
    open: HashMap<PublishedPort, Vec<JoinHandle<()>>>,
}

impl Listeners {
    fn update<B: Backend>(&mut self, engine: &Arc<Engine<B>>, ports: &[PublishedPort]) {
        let shared = self.web.as_ref().map(|web| web.port);
        let is_shared =
            |port: &PublishedPort| port.protocol == Protocol::Tcp && Some(port.port) == shared;
        if let Some(web) = &self.web {
            let published = ports.iter().filter(|port| is_shared(port));
            web.publish(published.map(|port| port.exposure).max());
        }
        self.open.retain(|port, tasks| {
            let keep = ports.contains(port);
            if !keep {
                for task in tasks.iter() {
                    task.abort();
                }
            }
            keep
        });
        for port in ports {
            if self.open.contains_key(port) || is_shared(port) {
                continue;
            }
            let mut tasks = Vec::new();
            for address in addresses(port) {
                let task = match port.protocol {
                    Protocol::Tcp => listen(address)
                        .map(|listener| tokio::spawn(accept(listener, *port, engine.clone()))),
                    Protocol::Udp => bind_udp(address)
                        .map(|socket| tokio::spawn(receive(socket, *port, engine.clone()))),
                };
                match task {
                    Ok(task) => tasks.push(task),
                    Err(error) => log!("cannot listen on {address}: {error}"),
                }
            }
            self.open.insert(*port, tasks);
        }
    }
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
        socket.set_reuse_address(true)?;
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

async fn accept<B: Backend>(
    listener: TcpListener,
    PublishedPort { port, exposure, .. }: PublishedPort,
    engine: Arc<Engine<B>>,
) {
    loop {
        match listener.accept().await {
            Ok((client, _)) if exposure == Exposure::Loopback && !came_to_loopback(&client) => {}
            Ok((client, _)) => {
                let engine = engine.clone();
                tokio::spawn(async move {
                    if let Err(error) = carry(client, Vec::new(), port, &engine).await {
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

/// Carries a connection to a published port in the guest. `early` was read
/// from it already.
pub async fn carry<B: Backend>(
    client: TcpStream,
    early: Vec<u8>,
    port: u16,
    engine: &Arc<Engine<B>>,
) -> io::Result<()> {
    let _activity = engine.activity();
    client.set_nodelay(true)?;
    let mut guest = engine.connect(STREAM_PORT).await?;
    guest
        .write_all(&encode(&StreamTarget::Port { port }).map_err(io::Error::other)?)
        .await?;
    finished(hidecore_stream::relay(with_early(early, client), guest).await)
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

type Flows = Arc<Mutex<HashMap<SocketAddr, mpsc::Sender<Vec<u8>>>>>;

/// Datagrams from the Mac's clients on one address, each client to its own
/// stream.
async fn receive<B: Backend>(
    socket: UdpSocket,
    PublishedPort { port, exposure, .. }: PublishedPort,
    engine: Arc<Engine<B>>,
) {
    let socket = Arc::new(socket);
    let flows: Flows = Arc::default();
    let mut datagram = vec![0; MAX_DATAGRAM];
    loop {
        let (len, client) = match socket.recv_from(&mut datagram).await {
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
                tokio::spawn(async move {
                    if let Err(error) = flow(receiver, &socket, client, port, &engine).await {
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

/// One client's stream to the guest, until neither side has sent anything
/// for [`UDP_IDLE`].
async fn flow<B: Backend>(
    mut outgoing: mpsc::Receiver<Vec<u8>>,
    socket: &UdpSocket,
    client: SocketAddr,
    port: u16,
    engine: &Arc<Engine<B>>,
) -> io::Result<()> {
    let _activity = engine.activity();
    let mut guest = engine.connect(STREAM_PORT).await?;
    guest
        .write_all(&encode(&StreamTarget::UdpPort { port }).map_err(io::Error::other)?)
        .await?;
    let (mut reader, mut writer) = guest.split();
    let last_reply = Mutex::new(Instant::now());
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
            *last_reply.lock().expect("never poisoned") = Instant::now();
        }
    };
    let requests = async {
        loop {
            match tokio::time::timeout(UDP_IDLE, outgoing.recv()).await {
                Ok(Some(bytes)) => {
                    writer.write_all(&datagram_header(bytes.len())).await?;
                    writer.write_all(&bytes).await?;
                }
                Ok(None) => return Ok(()),
                Err(_) => {
                    let quiet = last_reply.lock().expect("never poisoned").elapsed();
                    if quiet >= UDP_IDLE {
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
}
