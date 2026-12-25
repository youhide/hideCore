//! Keeps a connection for as long as somebody looks at that engine.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use super::question::{About, Answer, Question};
use super::tunnel::{Place, There, Trouble, Tunnel, Wish, ping};
use super::{Address, State, Stuck};

/// How long to wait before the next try, at first and at most.
const RETRY: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(60));
/// How long a connection has to have lasted for the next one to be tried at once.
const LASTED: Duration = Duration::from_secs(60);
/// How long an engine may take to answer when it is asked whether it is still there.
const THERE: Duration = Duration::from_secs(3);
/// How often it is looked whether a question is still asked.
const ASKED: Duration = Duration::from_millis(100);

/// An engine on another computer. Dropped, its connection ends.
pub struct Remote {
    shared: Arc<Shared>,
    docker: PathBuf,
}

struct Shared {
    now: Mutex<Now>,
    news: Condvar,
    changed: Box<dyn Fn(State) + Send + Sync>,
    /// Held while a state is told, so that they are told in their order.
    telling: Mutex<()>,
}

struct Now {
    state: State,
    closed: bool,
    /// The program ends too, and waits for this.
    hurries: bool,
    /// Nothing of it is on this computer any more.
    gone: bool,
    ended: bool,
    /// Somebody looks again: whether it is still there, or is by now.
    look: bool,
    /// The user did something about it.
    again: bool,
    login: Login,
    /// Something had to be typed or touched for the last login. The next one waits for the
    /// user, whom nobody asks for a code out of nowhere.
    needs_user: bool,
    /// How many questions there were.
    questions: u64,
    /// As of the last connection.
    there: There,
}

/// The one that is under way.
#[derive(Default)]
struct Login {
    /// The user began it, so they are there for a question.
    may_ask: bool,
    last: Option<About>,
    answer: Option<Answer>,
    /// It goes no further than a question.
    ends: Option<Stuck>,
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
                hurries: false,
                gone: false,
                ended: false,
                look: false,
                again: false,
                login: Login::default(),
                needs_user: false,
                questions: 0,
                there: There::default(),
            }),
            news: Condvar::new(),
            changed: Box::new(changed),
            telling: Mutex::new(()),
        });
        let docker = place.docker();
        let keeps = shared.clone();
        thread::Builder::new()
            .name("remote".to_owned())
            .spawn(move || {
                keeps.keep(&address, &place);
                drop(place);
                keeps.now().gone = true;
                keeps.news.notify_all();
            })?;
        Ok(Self { shared, docker })
    }

    /// Ends the connection because the program ends, which would leave the connection's files
    /// behind if it did not wait for that.
    pub fn end(&self) -> Ending {
        let mut now = self.shared.now();
        (now.closed, now.hurries) = (true, true);
        drop(now);
        self.shared.news.notify_all();
        Ending(self.shared.clone())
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

    /// Answers the question `id`, if it is still asked.
    pub fn answer(&self, id: u64, answer: Answer) {
        self.shared
            .now()
            .reply(id, |login| login.answer = Some(answer));
        self.shared.news.notify_all();
    }

    /// Gives up the connection that asks it.
    pub fn close(&self, id: u64) {
        self.shared
            .now()
            .reply(id, |login| login.ends = Some(Stuck::Closed));
        self.shared.news.notify_all();
    }
}

/// A connection that ends.
pub struct Ending(Arc<Shared>);

impl Ending {
    /// Whether nothing of it is left on this computer, waiting for that no longer than `limit`.
    pub fn wait(&self, limit: Duration) -> bool {
        let waited = (self.0.news).wait_timeout_while(self.0.now(), limit, |now| !now.gone);
        waited.expect("never poisoned").0.gone
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.shared.now().closed = true;
        self.shared.news.notify_all();
    }
}

impl Now {
    fn reply(&mut self, id: u64, reply: impl FnOnce(&mut Login)) {
        if matches!(&self.state, State::Asking(question) if question.id == id) {
            reply(&mut self.login);
        }
    }
}

impl Shared {
    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().expect("never poisoned")
    }

    fn set(&self, state: State) {
        self.set_if(state, |_| true);
    }

    fn set_if(&self, state: State, is_so: impl FnOnce(&Now) -> bool) {
        let _telling = self.telling.lock().expect("never poisoned");
        let mut now = self.now();
        if now.closed || now.state == state || !is_so(&now) {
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

    /// Puts a question to the user, and waits for the answer for as long as it `is_asked`.
    fn ask(&self, about: About, is_asked: &dyn Fn() -> bool) -> Option<Answer> {
        let question = {
            let mut now = self.now();
            if !matches!(about, About::Key(_)) {
                now.needs_user = true;
            }
            if now.login.may_ask {
                now.questions += 1;
                let again = now.login.last.as_ref() == Some(&about);
                now.login.last = Some(about.clone());
                let id = now.questions;
                Some(Question { id, about, again })
            } else {
                now.login.ends = Some(Stuck::Asks(None));
                None
            }
        };
        let id = question.as_ref().map(|question| question.id);
        if let Some(question) = question {
            self.set(State::Asking(question));
        }
        let is_ours = |state: &State| matches!(state, State::Asking(now) if Some(now.id) == id);
        let answer = loop {
            let now = self.now();
            let waited = self.news.wait_timeout(now, ASKED);
            let mut now = waited.expect("never poisoned").0;
            let answer = match is_ours(&now.state) {
                true => now.login.answer.take(),
                false => None,
            };
            drop(now);
            // One that was given up stays without a word until `ssh` is gone: the end of the
            // question would be an empty answer.
            if answer.is_some() || !is_asked() {
                break answer;
            }
        };
        self.set_if(State::Connecting, |now| {
            is_ours(&now.state) && now.login.ends.is_none()
        });
        answer
    }

    fn wish(&self) -> Wish {
        let mut now = self.now();
        if now.closed {
            return Wish::Ends(Trouble::Away(String::new()));
        }
        if let Some(why) = now.login.ends.take() {
            return Wish::Ends(Trouble::Stuck(why));
        }
        match now.state {
            State::Asking(_) => Wish::Asks,
            _ => Wish::Goes,
        }
    }

    fn keep(self: &Arc<Self>, address: &Address, place: &Place) {
        let mut retry = RETRY.0;
        let mut may_ask = true;
        loop {
            {
                let mut now = self.now();
                now.login = Login {
                    may_ask,
                    ..Login::default()
                };
                (now.ended, now.look, now.again) = (false, false, false);
            }
            self.set(State::Connecting);
            let begun = Instant::now();
            let (tells, asks) = (self.clone(), self.clone());
            let ask = move |about, is_asked: &dyn Fn() -> bool| asks.ask(about, is_asked);
            let ended = move || {
                tells.now().ended = true;
                tells.news.notify_all();
            };
            let trouble = match Tunnel::open(place, address, || self.wish(), ask, ended) {
                Ok(mut tunnel) => {
                    {
                        let mut now = self.now();
                        now.there = tunnel.there().clone();
                        let asked = now.login.last.as_ref();
                        now.needs_user = asked.is_some_and(|last| !matches!(last, About::Key(_)));
                    }
                    self.set(State::Connected);
                    let Some(trouble) = self.stay(&tunnel, place) else {
                        if self.now().hurries {
                            tunnel.hurry();
                        }
                        return;
                    };
                    if begun.elapsed() > LASTED {
                        retry = RETRY.0;
                    }
                    trouble
                }
                Err(trouble) => trouble,
            };
            let trouble = match trouble {
                Trouble::Away(why) if self.now().needs_user => {
                    Trouble::Stuck(Stuck::Asks(Some(why)))
                }
                other => other,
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
            may_ask = self.now().again;
            retry = if may_ask {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_ends_with_it_can_wait_until_its_files_are_gone() {
        let folder = tempfile::tempdir().unwrap();
        let within = folder.path().join("remote");
        // Nobody listens there. With or without an `ssh` here, there is no connection.
        let address = Address::parse("ssh://127.0.0.1:1").unwrap();
        let place = Place::by(&within, Vec::new()).unwrap();
        let remote = Remote::at(address, place, |_| {}).unwrap();
        assert_eq!(std::fs::read_dir(&within).unwrap().count(), 1);

        assert!(remote.end().wait(Duration::from_secs(20)));
        assert_eq!(std::fs::read_dir(&within).unwrap().count(), 0);
    }
}
