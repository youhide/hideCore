//! Keeps a connection for as long as somebody looks at that engine.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use super::tunnel::{Place, There, Trouble, Tunnel, ping};
use super::{Address, State};

/// How long to wait before the next try, at first and at most.
const RETRY: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(60));
/// How long a connection has to have lasted for the next one to be tried at once.
const LASTED: Duration = Duration::from_secs(60);
/// How long an engine may take to answer when it is asked whether it is still there.
const THERE: Duration = Duration::from_secs(3);

/// An engine on another computer. Dropped, its connection ends.
pub struct Remote {
    shared: Arc<Shared>,
    docker: PathBuf,
}

struct Shared {
    now: Mutex<Now>,
    news: Condvar,
    changed: Box<dyn Fn(State) + Send + Sync>,
}

struct Now {
    state: State,
    closed: bool,
    ended: bool,
    /// Somebody looks again: whether it is still there, or is by now.
    look: bool,
    /// The user did something about it.
    again: bool,
    /// As of the last connection.
    there: There,
}

impl Remote {
    /// Connects, and again whenever the connection was lost. Its files are in a folder of
    /// their own in `within`. `changed` is called for each state after
    /// [`State::Connecting`], on a thread of this module's.
    pub fn keep(
        address: Address,
        within: &Path,
        changed: impl Fn(State) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::at(address, Self::place(within)?, changed)
    }

    /// Where one will be, for who has to know before it is there.
    pub(crate) fn place(within: &Path) -> io::Result<Place> {
        Place::new(within)
    }

    pub(crate) fn at(
        address: Address,
        place: Place,
        changed: impl Fn(State) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            now: Mutex::new(Now {
                state: State::Connecting,
                closed: false,
                ended: false,
                look: false,
                again: false,
                there: There::default(),
            }),
            news: Condvar::new(),
            changed: Box::new(changed),
        });
        let docker = place.docker();
        let keeps = shared.clone();
        thread::Builder::new()
            .name("remote".to_owned())
            .spawn(move || keeps.keep(&address, &place))?;
        Ok(Self { shared, docker })
    }

    /// Where the engine's socket is, on this computer, while it is connected.
    pub fn docker(&self) -> &Path {
        &self.docker
    }

    pub fn state(&self) -> State {
        self.shared.now().state.clone()
    }

    /// Where the engine is over there, for a command that is run there.
    pub(crate) fn there(&self) -> There {
        self.shared.now().there.clone()
    }

    /// Somebody looks, maybe after a while in which this computer slept: a connection that
    /// is there has to answer, and one that is not is tried at once. One that needs the
    /// user stays as it is.
    pub fn look(&self) {
        self.shared.now().look = true;
        self.shared.news.notify_all();
    }

    /// Tries it now, whatever was wrong.
    pub fn again(&self) {
        self.shared.now().again = true;
        self.shared.news.notify_all();
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.shared.now().closed = true;
        self.shared.news.notify_all();
    }
}

impl Shared {
    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().expect("never poisoned")
    }

    fn set(&self, state: State) {
        let mut now = self.now();
        if now.closed || now.state == state {
            return;
        }
        now.state = state.clone();
        drop(now);
        (self.changed)(state);
    }

    /// Waits until `ready`, or for `limit`. False once this is closed.
    fn wait(&self, limit: Option<Duration>, ready: impl Fn(&Now) -> bool) -> bool {
        let now = self.now();
        let waiting = |now: &mut Now| !now.closed && !ready(now);
        let now = match limit {
            Some(limit) => {
                let waited = self.news.wait_timeout_while(now, limit, waiting);
                waited.expect("never poisoned").0
            }
            None => (self.news.wait_while(now, waiting)).expect("never poisoned"),
        };
        !now.closed
    }

    fn keep(self: &Arc<Self>, address: &Address, place: &Place) {
        let mut retry = RETRY.0;
        loop {
            {
                let mut now = self.now();
                (now.ended, now.look, now.again) = (false, false, false);
            }
            self.set(State::Connecting);
            let begun = Instant::now();
            let (tells, wants) = (self.clone(), || !self.now().closed);
            let ended = move || {
                tells.now().ended = true;
                tells.news.notify_all();
            };
            let trouble = match Tunnel::open(place, address, wants, ended) {
                Ok(tunnel) => {
                    self.now().there = tunnel.there().clone();
                    self.set(State::Connected);
                    let Some(trouble) = self.stay(&tunnel, place) else {
                        return;
                    };
                    if begun.elapsed() > LASTED {
                        retry = RETRY.0;
                    }
                    trouble
                }
                Err(trouble) => trouble,
            };
            let more = match trouble {
                Trouble::Away(why) => {
                    self.set(State::Away(why));
                    self.wait(Some(retry), |now| now.look || now.again)
                }
                Trouble::Stuck(why) => {
                    self.set(State::Stuck(why));
                    self.wait(None, |now| now.again)
                }
            };
            if !more {
                return;
            }
            retry = if self.now().again {
                RETRY.0
            } else {
                (retry * 2).min(RETRY.1)
            };
        }
    }

    /// Stays with a connection to its end, and says why that came. `None` when nobody wants
    /// it any more.
    fn stay(&self, tunnel: &Tunnel, place: &Place) -> Option<Trouble> {
        loop {
            if !self.wait(None, |now| now.ended || now.look || now.again) {
                return None;
            }
            if tunnel.has_ended() {
                // It was let in before, so whatever it says, it may be again.
                return Some(match tunnel.why() {
                    Trouble::Stuck(_) => Trouble::Away("The connection ended.".to_owned()),
                    away => away,
                });
            }
            {
                let mut now = self.now();
                (now.look, now.again) = (false, false);
            }
            if let Err(error) = ping(&place.docker(), THERE) {
                return Some(Trouble::Away(error.to_string()));
            }
        }
    }
}
