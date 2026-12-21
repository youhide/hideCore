//! Published ports: for every port the containers publish, the Mac listens
//! on the same number and carries each connection to the guest over vsock.
//!
//! The agent feeds the list ([`HostMessage::Subscribe`]) while the engine
//! runs. A port is heard on `127.0.0.1` and `::1`, or on every interface
//! when the container asked for an address. TCP only for now.

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use hidecore_core::guest::{
    AGENT_PORT, AgentMessage, Exposure, HostMessage, Protocol, PublishedPort, STREAM_PORT,
    StreamTarget,
};
use hidecore_core::model::EngineState;
use hidecore_core::protocol::encode;
use socket2::{Domain, Socket, Type};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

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
            Ok(AgentMessage::Ports { ports }) => listeners.update(engine, &ports),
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
            if port.protocol == Protocol::Udp {
                log!(
                    "UDP port {} is not forwarded: only TCP is, so far",
                    port.port
                );
                self.open.insert(*port, Vec::new());
                continue;
            }
            let mut tasks = Vec::new();
            for address in addresses(port) {
                match listen(address) {
                    Ok(listener) => {
                        tasks.push(tokio::spawn(accept(listener, port.port, engine.clone())));
                    }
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
