//! Published ports: for every port the containers publish, the Mac listens
//! on the same number and carries each connection to the guest over vsock.
//!
//! The agent feeds the list ([`HostMessage::Subscribe`]) while the engine
//! runs. A port is heard on `127.0.0.1` and `::1`, or on every interface
//! when the container asked for an address.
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
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// How long a UDP client may be quiet before its stream closes.
const UDP_IDLE: Duration = Duration::from_secs(120);

use crate::agent::Agent;
use crate::engine::{Backend, Engine};

/// Keeps the Mac's listeners in step with the guest's published ports, for
/// as long as the daemon runs.
pub async fn forward<B: Backend>(engine: Arc<Engine<B>>) {
    let mut state = engine.state();
    let mut listeners = Listeners::default();
    loop {
        if *state.borrow_and_update() == EngineState::Running {
            if let Err(error) = follow(&engine, &mut listeners).await {
                log!("published ports: {error}");
            }
            listeners.update(&engine, &[]);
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
    loop {
        match agent.next().await {
            Ok(AgentMessage::Containers {
                running,
                ports,
                mounts,
            }) => {
                engine.note_containers(running, mounts);
                listeners.update(engine, &ports);
            }
            Ok(other) => return Err(io::Error::other(format!("unexpected {other:?}"))),
            // The guest powered off.
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(error),
        }
    }
}

#[derive(Default)]
struct Listeners {
    open: HashMap<PublishedPort, Vec<JoinHandle<()>>>,
}

impl Listeners {
    fn update<B: Backend>(&mut self, engine: &Arc<Engine<B>>, ports: &[PublishedPort]) {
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
            if self.open.contains_key(port) {
                continue;
            }
            let mut tasks = Vec::new();
            for address in addresses(port) {
                let task = match port.protocol {
                    Protocol::Tcp => listen(address)
                        .map(|listener| tokio::spawn(accept(listener, port.port, engine.clone()))),
                    Protocol::Udp => bind_udp(address)
                        .map(|socket| tokio::spawn(receive(socket, port.port, engine.clone()))),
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

/// A listener on one address. IPv6 sockets take only IPv6, so the IPv4 one
/// beside them can bind the same port.
fn listen(address: SocketAddr) -> io::Result<TcpListener> {
    let socket = Socket::new(Domain::for_address(address), Type::STREAM, None)?;
    if address.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    socket.set_reuse_address(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    socket.listen(1024)?;
    TcpListener::from_std(socket.into())
}

async fn accept<B: Backend>(listener: TcpListener, port: u16, engine: Arc<Engine<B>>) {
    loop {
        match listener.accept().await {
            Ok((client, _)) => {
                let engine = engine.clone();
                tokio::spawn(async move {
                    if let Err(error) = carry(client, port, &engine).await {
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

async fn carry<B: Backend>(
    mut client: TcpStream,
    port: u16,
    engine: &Arc<Engine<B>>,
) -> io::Result<()> {
    let _activity = engine.activity();
    client.set_nodelay(true)?;
    let mut guest = engine.connect(STREAM_PORT).await?;
    guest
        .write_all(&encode(&StreamTarget::Port { port }).map_err(io::Error::other)?)
        .await?;
    match tokio::io::copy_bidirectional(&mut client, &mut guest).await {
        Ok(_) => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn bind_udp(address: SocketAddr) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::for_address(address), Type::DGRAM, None)?;
    if address.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    UdpSocket::from_std(socket.into())
}

type Flows = Arc<Mutex<HashMap<SocketAddr, mpsc::Sender<Vec<u8>>>>>;

/// Datagrams from the Mac's clients on one address, each client to its own
/// stream.
async fn receive<B: Backend>(socket: UdpSocket, port: u16, engine: Arc<Engine<B>>) {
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
