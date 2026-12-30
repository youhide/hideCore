//! What listens while "Build for other computers" is on, on a runtime of its own, and the
//! connections of those that build here.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError, RwLock, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use hidecore_core::guest::{STREAM_PORT, StreamTarget};
use hidecore_peers::door::{Asked, Caller, Door, Networks};
use hidecore_peers::page::Page;
use hidecore_peers::pairing::About;
use hidecore_peers::pairs::Pairs;
use socket2::{Domain, Socket, Type};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpListener;
use tokio::runtime::Runtime;
use tokio::sync::{Notify, mpsc};
use tokio::time::Instant;

use super::{Peers, Times, blocking, net, seconds_now};
use crate::engine::Backend;
use crate::ports;

/// So long a caller that cannot be served may take to ask.
const TURNED_AWAY: Duration = Duration::from_secs(30);

/// The door, with the runtime that it runs on.
pub struct Listening {
    runtime: Option<Runtime>,
    pub page: Page,
    /// Who asks to be paired, for one page at a time.
    pub asked: Arc<tokio::sync::Mutex<mpsc::Receiver<Asked>>>,
}

impl Listening {
    /// Closes the port and every connection, and waits until they are gone.
    pub async fn close(mut self) {
        self.page.close();
        if let Some(runtime) = self.runtime.take() {
            let gone = blocking(move || {
                runtime.shutdown_timeout(Duration::from_secs(5));
                Ok(())
            });
            let _ = gone.await;
        }
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        // Where a runtime may not be waited for.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

fn listen(address: SocketAddr) -> io::Result<std::net::TcpListener> {
    let socket = Socket::new(Domain::for_address(address), Type::STREAM, None)?;
    if address.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    // Else the port stays taken for a while after it was closed. On Windows it means that
    // another may take it, so not there.
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.bind(&address.into())?;
    socket.listen(128)?;
    socket.set_nonblocking(true)?;
    Ok(socket.into())
}

/// The listeners for `address`, or for all of the computer's.
fn listeners(address: Option<IpAddr>, port: u16) -> io::Result<Vec<std::net::TcpListener>> {
    let first = address.unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let one = listen(SocketAddr::new(first, port))?;
    let port = one.local_addr()?.port();
    let mut all = vec![one];
    if address.is_none() {
        match listen(SocketAddr::new(Ipv6Addr::UNSPECIFIED.into(), port)) {
            Ok(six) => all.push(six),
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => return Err(error),
            // A computer without IPv6.
            Err(error) => log!("computers: no IPv6: {error}"),
        }
    }
    Ok(all)
}

impl<B: Backend> Peers<B> {
    /// Listens, unless it does already. What keeps it from it is the trouble that is shown.
    pub(super) async fn open_door(self: &Arc<Self>) -> io::Result<()> {
        let mut door = self.door.lock().await;
        if door.is_some() {
            return Ok(());
        }
        let (pairs, _) = self.pairs().await?;
        match self.listening(pairs).await {
            Ok(listening) => {
                *door = Some(listening);
                self.change(|state| state.trouble = None);
                Ok(())
            }
            Err(error) => {
                self.change(|state| state.trouble = Some(error.to_string()));
                Err(error)
            }
        }
    }

    pub(super) async fn close_door(&self) {
        let door = self.door.lock().await.take();
        if let Some(door) = door {
            door.close().await;
            log!("computers: not listening any more");
        }
        self.change(|state| state.addresses.clear());
    }

    async fn listening(self: &Arc<Self>, pairs: Arc<Pairs>) -> io::Result<Listening> {
        let (address, port) = (self.builds.address, self.builds.port);
        let me = self.clone();
        let (listeners, interfaces) = blocking(move || {
            let interfaces = (me.system.interfaces)()?;
            let listeners = listeners(address, port).map_err(|error| {
                io::Error::new(error.kind(), format!("port {port} cannot be had: {error}"))
            })?;
            Ok((listeners, interfaces))
        })
        .await?;
        let port = listeners[0].local_addr()?.port();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("computers")
            .enable_all()
            .build()?;
        let networks = Arc::new(RwLock::new(net::networks(&interfaces)));
        let shown = net::shown(&interfaces, &self.system.name, port, address);
        self.change(|state| state.addresses = shown);
        let page = Page::default();
        let (tell, asked) = mpsc::channel(1);
        let about = {
            let me = Arc::downgrade(self);
            move || about(&me)
        };
        let door = Arc::new(Door::new(
            pairs,
            page.clone(),
            tell,
            about,
            networks.clone(),
        ));
        let me = Arc::downgrade(self);
        let work = move |caller: Caller| {
            let me = me.upgrade();
            async move {
                if let Some(me) = me {
                    me.guest(caller).await;
                }
            }
        };
        {
            let _on = runtime.enter();
            for listener in listeners {
                let listener = TcpListener::from_std(listener)?;
                tokio::spawn(door.clone().serve(listener, work.clone()));
            }
            let me = Arc::downgrade(self);
            tokio::spawn(follow_networks(me, networks, port));
        }
        log!("computers: listening on port {port}");
        Ok(Listening {
            runtime: Some(runtime),
            page,
            asked: Arc::new(tokio::sync::Mutex::new(asked)),
        })
    }

    /// Keeps the port open for as long as it is wanted, also after it was taken.
    pub(super) async fn keep_listening(self: Arc<Self>) {
        loop {
            {
                let _turn = self.turn.lock().await;
                let (for_others, on_others) = {
                    let state = self.state();
                    (state.for_others, state.on_others)
                };
                if for_others {
                    let was = self.state().trouble.clone();
                    if let Err(error) = self.open_door().await {
                        let trouble = Some(error.to_string());
                        self.change(|state| state.trouble.clone_from(&trouble));
                        if was != trouble {
                            log!("computers: {error}");
                        }
                    }
                } else if on_others {
                    let opened = self.pairs().await;
                    let trouble = opened.err().map(|error| error.to_string());
                    self.change(|state| state.on_trouble = trouble);
                }
            }
            tokio::time::sleep(self.system.times.retry).await;
        }
    }

    /// One connection of a computer that is paired. It ends with the door, and when the computer is
    /// removed.
    async fn guest(self: Arc<Self>, caller: Caller) {
        let id = super::id(&caller.key);
        let _here = Here::arrive(self.clone(), id.clone(), caller.from.ip());
        let stream = caller.stream;
        if let Some(why) = self.no_room().await {
            turn_away(stream, why).await;
            return;
        }
        let _activity = self.engine.activity();
        let limits = self.limits().await;
        let me = self.clone();
        let interfaces = blocking(move || (me.system.interfaces)()).await;
        let interfaces = match interfaces {
            Ok(interfaces) => interfaces,
            Err(error) => {
                turn_away(stream, &error.to_string()).await;
                return;
            }
        };
        // It may build and nothing more here, whatever its rights say.
        let target = StreamTarget::Builder {
            whose: id.clone(),
            limits,
            reach: hidecore_core::builder::Reach {
                private_networks: caller.rights.private_networks,
                refused: net::refused(&interfaces),
            },
        };
        let tunnel = async {
            let me = self.clone();
            self.on_main(async move { me.ready().await }).await?;
            let engine = self.engine.clone();
            let guest = self
                .on_main(async move { engine.connect(STREAM_PORT).await })
                .await?;
            ports::ask_for(guest, target)
                .await?
                .map_err(io::Error::other)
        };
        match tunnel.await {
            Ok(tunnel) => {
                if let Err(error) = join(stream, tunnel, self.system.times).await {
                    log!("computers: a build of {id}: {error}");
                }
            }
            Err(error) => {
                log!("computers: nothing is built for {id}: {error}");
                turn_away(stream, &error.to_string()).await;
            }
        }
    }
}

/// What this computer says of itself once it is paired: where it can be called, as far as
/// another takes it.
fn about<B: Backend>(peers: &Weak<Peers<B>>) -> About {
    let (name, addresses) = peers.upgrade().map_or_else(Default::default, |peers| {
        (peers.system.name.clone(), peers.state().addresses.clone())
    });
    // A place has no brackets, so an address of IPv6 with its port is not one.
    let at = addresses
        .into_iter()
        .filter(|at| !at.contains('['))
        .take(16);
    About {
        name,
        at: at.collect(),
    }
}

async fn follow_networks<B: Backend>(
    peers: Weak<Peers<B>>,
    networks: Arc<RwLock<Networks>>,
    port: u16,
) {
    loop {
        let Some(me) = peers.upgrade() else { return };
        let every = me.system.times.networks;
        drop(me);
        tokio::time::sleep(every).await;
        let Some(me) = peers.upgrade() else { return };
        let looking = me.clone();
        match blocking(move || (looking.system.interfaces)()).await {
            Ok(interfaces) => {
                *networks.write().unwrap_or_else(PoisonError::into_inner) =
                    net::networks(&interfaces);
                let shown = net::shown(&interfaces, &me.system.name, port, me.builds.address);
                me.change(|state| state.addresses = shown);
            }
            Err(error) => log!("computers: this computer's networks: {error}"),
        }
    }
}

/// A connection of a guest, counted while it is there.
struct Here<B: Backend> {
    peers: Arc<Peers<B>>,
    id: hidecore_core::peers::Id,
    number: u64,
}

impl<B: Backend> Here<B> {
    fn arrive(peers: Arc<Peers<B>>, id: hidecore_core::peers::Id, from: IpAddr) -> Self {
        let number = peers.change(|state| {
            state.numbers += 1;
            let number = state.numbers;
            state
                .connections
                .entry(id.clone())
                .or_default()
                .push((number, from.to_canonical()));
            state.seen.insert(id.clone(), seconds_now());
            state.unwritten = true;
            number
        });
        Self { peers, id, number }
    }
}

impl<B: Backend> Drop for Here<B> {
    fn drop(&mut self) {
        self.peers.change(|state| {
            if let Some(all) = state.connections.get_mut(&self.id) {
                all.retain(|(number, _)| *number != self.number);
                if all.is_empty() {
                    state.connections.remove(&self.id);
                }
            }
            state.last_ended = Some(std::time::Instant::now());
            state.seen.insert(self.id.clone(), seconds_now());
            state.unwritten = true;
        });
    }
}

/// Tells a caller why nothing is built for it, in the words of the protocol it speaks.
async fn turn_away(caller: impl AsyncRead + AsyncWrite + Unpin, why: &str) {
    if let Err(error) = hidecore_grpc::gate::turn_away(caller, why, TURNED_AWAY).await {
        log!("computers: telling a caller: {error}");
    }
}

/// Carries the bytes both ways. Whoever ends first, the other direction is still read to its end
/// for a moment, so that a last word is read over there. One that says nothing for long enough
/// ends.
async fn join<C, T>(caller: C, tunnel: T, times: Times) -> io::Result<()>
where
    C: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let watch = Arc::new(Watch {
        ended: Notify::new(),
        last: Mutex::new(Instant::now()),
    });
    let caller = Watched {
        stream: caller,
        watch: watch.clone(),
    };
    let ended = async {
        watch.ended.notified().await;
        tokio::time::sleep(times.last_words).await;
    };
    let silent = async {
        loop {
            let until = *watch.last.lock().unwrap_or_else(PoisonError::into_inner) + times.idle;
            if Instant::now() >= until {
                return;
            }
            tokio::time::sleep_until(until).await;
        }
    };
    tokio::select! {
        carried = hidecore_stream::relay(caller, tunnel) => ports::finished(carried),
        () = ended => Ok(()),
        () = silent => Ok(()),
    }
}

struct Watch {
    /// One of the two ways ended.
    ended: Notify,
    /// When a byte went either way.
    last: Mutex<Instant>,
}

impl Watch {
    fn carried(&self) {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }
}

/// The caller's side, which tells when one of its ways ends.
struct Watched<S> {
    stream: S,
    watch: Arc<Watch>,
}

impl<S: AsyncRead + Unpin> AsyncRead for Watched<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buffer.filled().len();
        let room = buffer.remaining() > 0;
        let read = Pin::new(&mut self.stream).poll_read(context, buffer);
        match &read {
            Poll::Ready(Ok(())) if buffer.filled().len() > before => self.watch.carried(),
            Poll::Ready(Ok(())) if room => self.watch.ended.notify_one(),
            Poll::Ready(Err(_)) => self.watch.ended.notify_one(),
            _ => {}
        }
        read
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Watched<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.stream).poll_write(context, data);
        match &written {
            Poll::Ready(Ok(1..)) => self.watch.carried(),
            Poll::Ready(Err(_)) => self.watch.ended.notify_one(),
            _ => {}
        }
        written
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.watch.ended.notify_one();
        Pin::new(&mut self.stream).poll_shutdown(context)
    }
}
