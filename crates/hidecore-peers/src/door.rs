//! What listens on the network, only while the user has it on (ADR 0045, 1 and 4). Who comes
//! from outside the computer's own networks, who has no key that is known, and who comes with
//! too many others, is gone before anything of hideCore's hears of it.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use socket2::{SockRef, TcpKeepalive};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};
use tokio_rustls::LazyConfigAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::server::Acceptor;
use tokio_rustls::server::TlsStream;

use crate::Error;
use crate::key::PublicKey;
use crate::page::Page;
use crate::pairing::{About, Digits, Paired, Pairing};
use crate::pairs::{Guest, Known, Pairs, Rights};
use crate::tls::{Anybody, For, Secured, builder};

/// So many may be between their first byte and their key at once,
pub const AT_ONCE: usize = 32;
/// of these from one address, or from one network of IPv6, where a computer has as many addresses
/// as it wants,
pub const FROM_ONE: usize = 8;
/// and so many more from where a paired computer came from before, so that a few strangers do
/// not keep it out.
pub const FOR_KNOWN: usize = 8;
/// That many of these places are remembered,
const PLACES: usize = 32;
/// and each for so long.
pub const HANDSHAKE: Duration = Duration::from_secs(10);
/// So many connections one paired computer may have.
pub const OF_A_PAIR: usize = 64;
/// One that says nothing is asked whether it is there, else a laptop that went to sleep keeps its
/// connections here for good.
const SILENT: Duration = Duration::from_secs(30);

/// The networks that the computer is in, each as an address and the bits that are the network's.
#[derive(Debug, Clone, Default)]
pub struct Networks(Vec<(IpAddr, u8)>);

impl Networks {
    pub fn new(networks: impl IntoIterator<Item = (IpAddr, u8)>) -> Self {
        let real = networks.into_iter().filter(|(_, bits)| *bits > 0);
        Self(real.collect())
    }

    pub fn has(&self, address: IpAddr) -> bool {
        let address = address.to_canonical();
        self.0.iter().any(|(own, bits)| match (own, address) {
            (IpAddr::V4(own), IpAddr::V4(address)) => {
                let bits = u32::from(*bits).min(32);
                (own.to_bits() ^ address.to_bits()) >> (32 - bits) == 0
            }
            (IpAddr::V6(own), IpAddr::V6(address)) => {
                let bits = u32::from(*bits).min(128);
                (own.to_bits() ^ address.to_bits()) >> (128 - bits) == 0
            }
            _ => false,
        })
    }
}

/// A paired computer that called.
#[derive(Debug)]
pub struct Caller {
    pub key: PublicKey,
    pub rights: Rights,
    pub from: SocketAddr,
    pub stream: TlsStream<TcpStream>,
}

/// Somebody wants to be paired, and the digits have to be shown.
#[derive(Debug)]
pub struct Asked {
    pub digits: Digits,
    /// What this computer's user says. Dropped, it is a no.
    pub answer: oneshot::Sender<bool>,
    /// What came of it.
    pub done: oneshot::Receiver<Result<Guest, Error>>,
}

pub struct Door {
    pairs: Arc<Pairs>,
    known: Known,
    page: Page,
    asked: mpsc::Sender<Asked>,
    about: Arc<dyn Fn() -> About + Send + Sync>,
    networks: Arc<RwLock<Networks>>,
    work: Arc<ServerConfig>,
    pairing: Arc<ServerConfig>,
    own: PublicKey,
    slots: Arc<Semaphore>,
    /// For who comes from one of `places`.
    kept: Arc<Semaphore>,
    places: Mutex<VecDeque<IpAddr>>,
    from: Counts<IpAddr>,
    working: Counts<PublicKey>,
}

type Counts<K> = Arc<Mutex<HashMap<K, usize>>>;

/// One of a counted few. It gives its place back when it goes.
struct Place<K: Eq + std::hash::Hash + Copy> {
    counts: Counts<K>,
    of: K,
}

impl<K: Eq + std::hash::Hash + Copy> Place<K> {
    fn take(counts: &Counts<K>, of: K, most: usize) -> Option<Self> {
        let mut all = counts.lock().unwrap_or_else(PoisonError::into_inner);
        let count = all.entry(of).or_default();
        if *count >= most {
            return None;
        }
        *count += 1;
        drop(all);
        Some(Self {
            counts: counts.clone(),
            of,
        })
    }
}

impl<K: Eq + std::hash::Hash + Copy> Drop for Place<K> {
    fn drop(&mut self) {
        let mut all = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = all.get_mut(&self.of) {
            *count -= 1;
            if *count == 0 {
                all.remove(&self.of);
            }
        }
    }
}

enum Came {
    Work(Box<TlsStream<TcpStream>>),
    Pairing(Box<TlsStream<TcpStream>>),
}

/// By what callers are told apart before they show a key.
fn place(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(address) => IpAddr::V6((address.to_bits() >> 64 << 64).into()),
        address => address,
    }
}

impl Door {
    /// `asked` is told of strangers while `page` is open.
    pub fn new(
        pairs: Arc<Pairs>,
        page: Page,
        asked: mpsc::Sender<Asked>,
        about: impl Fn() -> About + Send + Sync + 'static,
        networks: Arc<RwLock<Networks>>,
    ) -> Self {
        let key = pairs.key();
        let known = pairs.known();
        Self {
            own: key.public(),
            work: builder(key.clone(), Arc::new(known.clone()), For::Work),
            pairing: builder(key, Arc::new(Anybody), For::Pairing),
            pairs,
            known,
            page,
            asked,
            about: Arc::new(about),
            networks,
            slots: Arc::new(Semaphore::new(AT_ONCE)),
            kept: Arc::new(Semaphore::new(FOR_KNOWN)),
            places: Mutex::default(),
            from: Counts::default(),
            working: Counts::default(),
        }
    }

    /// Takes who comes, until it is dropped or this computer gets a new key. Then all connections
    /// end with it.
    ///
    /// It wants a runtime of its own: each caller, also a stranger, has this computer sign once, for which a
    /// security chip can take a tenth of a second.
    pub async fn serve<Work>(
        self: Arc<Self>,
        listener: TcpListener,
        work: impl Fn(Caller) -> Work + Clone + Send + Sync + 'static,
    ) where
        Work: Future<Output = ()> + Send + 'static,
    {
        let mut all = JoinSet::new();
        let mut renewed = std::pin::pin!(self.known.renewed(self.own));
        loop {
            let (stream, from) = tokio::select! {
                () = &mut renewed => return self.page.close(),
                came = listener.accept() => match came {
                    Ok(came) => came,
                    // Too many files are open, or the caller is gone already.
                    Err(error) => {
                        log::debug!("nobody could be let in: {error}");
                        sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                },
                Some(_) = all.join_next() => continue,
            };
            let near = self.networks.read().unwrap_or_else(PoisonError::into_inner);
            if !near.has(from.ip()) {
                continue;
            }
            drop(near);
            let place = place(from.ip());
            // Before anything runs for it: many from one address would else have all the slots
            // for a moment, and keep out who comes from another.
            let Some(one_of_few) = Place::take(&self.from, place, FROM_ONE) else {
                continue;
            };
            let been = self.places().contains(&place);
            let slot = self.slots.clone().try_acquire_owned();
            let slot = slot.or_else(|full| match been {
                true => self.kept.clone().try_acquire_owned(),
                false => Err(full),
            });
            let Ok(slot) = slot else { continue };
            let (door, work) = (self.clone(), work.clone());
            all.spawn(async move {
                let came = {
                    let _held = (slot, one_of_few);
                    let _ = stream.set_nodelay(true);
                    let silent = TcpKeepalive::new()
                        .with_time(SILENT)
                        .with_interval(SILENT / 3);
                    let _ = SockRef::from(&stream).set_tcp_keepalive(&silent);
                    timeout(HANDSHAKE, door.recognize(stream)).await
                };
                match came {
                    Ok(Ok(Came::Work(stream))) => door.work(*stream, from, work).await,
                    Ok(Ok(Came::Pairing(stream))) => door.pair(*stream).await,
                    // No name and no key: whoever wants can fill a log with these.
                    Ok(Err(error)) => log::debug!("somebody was not let in: {error}"),
                    Err(_) => log::debug!("somebody took too long to say who it is"),
                }
            });
        }
    }

    fn places(&self) -> std::sync::MutexGuard<'_, VecDeque<IpAddr>> {
        self.places.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn remember(&self, place: IpAddr) {
        let mut places = self.places();
        places.retain(|other| *other != place);
        places.push_front(place);
        places.truncate(PLACES);
    }

    /// The handshake. Whoever comes out of it as [`Came::Work`] has shown a key that is known.
    async fn recognize(&self, stream: TcpStream) -> Result<Came, Error> {
        let hello = LazyConfigAcceptor::new(Acceptor::default(), stream).await?;
        let for_pairing = hello
            .client_hello()
            .alpn()
            .is_some_and(|mut names| names.any(|name| name == For::Pairing.name()));
        if for_pairing {
            if !self.page.is_free() {
                return Err(Error::NotNow);
            }
            let stream = hello.into_stream(self.pairing.clone()).await?;
            return Ok(Came::Pairing(Box::new(stream)));
        }
        let stream = hello.into_stream(self.work.clone()).await?;
        // rustls lets one through that names nothing.
        if !stream.is_for(For::Work) {
            return Err(Error::Unexpected);
        }
        Ok(Came::Work(Box::new(stream)))
    }

    async fn work<Work: Future<Output = ()>>(
        &self,
        stream: TlsStream<TcpStream>,
        from: SocketAddr,
        work: impl Fn(Caller) -> Work,
    ) {
        // It may have been removed since its key was looked at.
        let Some((key, rights)) = stream
            .other()
            .and_then(|key| Some((key, self.known.rights(&key)?)))
        else {
            return;
        };
        self.remember(place(from.ip()));
        let Some(_place) = Place::take(&self.working, key, OF_A_PAIR) else {
            return log::debug!("a paired computer has too many connections");
        };
        let caller = Caller {
            key,
            rights,
            from,
            stream,
        };
        tokio::select! {
            biased;
            () = self.known.ended(&key, rights) => {}
            () = work(caller) => {}
        }
    }

    async fn pair(&self, stream: TlsStream<TcpStream>) {
        let pairing = match Pairing::called(stream, self.own, &self.page).await {
            Ok(pairing) => pairing,
            Err(error) => return log::debug!("a pairing ended before its digits: {error}"),
        };
        let (answer, answered) = oneshot::channel();
        let (tell, done) = oneshot::channel();
        let asked = Asked {
            digits: pairing.digits(),
            answer,
            done,
        };
        if self.asked.try_send(asked).is_err() {
            return;
        }
        let ours = async { answered.await.unwrap_or(false) };
        let keep = |paired: Paired| {
            let guest = Guest {
                key: paired.key,
                name: paired.about.name,
                rights: Rights::default(),
            };
            self.pairs.let_in(self.own, guest.clone())?;
            Ok(guest)
        };
        let kept = pairing.decide(ours, &(self.about)(), keep).await;
        let _ = tell.send(kept);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_computer_is_one_place_whatever_address_it_takes() {
        let place = |address: &str| place(address.parse().unwrap());
        assert_eq!(place("2001:db8::1"), place("2001:db8::ffff:0:0:2"));
        assert_ne!(place("2001:db8::1"), place("2001:db8:0:1::1"));
        assert_eq!(place("::ffff:10.0.0.5"), place("10.0.0.5"));
        assert_ne!(place("10.0.0.6"), place("10.0.0.5"));
    }

    #[test]
    fn only_the_computers_own_networks_are_near() {
        let networks = Networks::new([
            ("10.0.0.7".parse().unwrap(), 24),
            ("2001:db8:1::7".parse().unwrap(), 64),
            ("192.0.2.1".parse().unwrap(), 32),
            // Some programs for private networks have one like this.
            ("198.51.100.1".parse().unwrap(), 0),
        ]);
        let has = |address: &str| networks.has(address.parse().unwrap());
        for near in [
            "10.0.0.1",
            "::ffff:10.0.0.200",
            "2001:db8:1::1",
            "192.0.2.1",
        ] {
            assert!(has(near), "{near}");
        }
        for far in [
            "10.0.1.1",
            "203.0.113.5",
            "2001:db8:2::1",
            "192.0.2.2",
            "::1",
            "::a00:1",
        ] {
            assert!(!has(far), "{far}");
        }
        assert!(!Networks::default().has("127.0.0.1".parse().unwrap()));
    }
}
