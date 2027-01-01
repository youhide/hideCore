//! The live picture, as GPUI entities follow it: [`Store`] notifies whoever
//! observes it when there is news.

use std::collections::{BTreeSet, HashMap};
use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use futures::StreamExt;
use futures::channel::{mpsc, oneshot};
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, SharedString, Task};
use hidecore_client::docker::Engine;
use hidecore_client::live::{Action, Far, Live, Snapshot, Sockets};
use hidecore_client::remote::{self, Address, Answer, State, Stuck};
use hidecore_client::shell::Place;
use hidecore_client::unused::{Unused, What};
use hidecore_core::disk::DiskUse;
use hidecore_core::kubernetes::Room;
use hidecore_core::paths::Paths;

use crate::asked::Asked;
use crate::daemon::{self, Problem, Start};
use crate::quit;
use crate::remembered::Remembered;
use crate::shown;
use crate::work::{Job, Work};

/// Work goes on, or is over.
#[derive(Clone, Copy)]
pub struct WorkNews;

impl EventEmitter<WorkNews> for Store {}

/// Work is over that the user did not stop.
#[derive(Clone)]
pub struct WorkOver {
    pub kind: &'static str,
    /// Such as `Pulling nginx`.
    pub doing: SharedString,
    pub took: Duration,
    /// Why, if it failed.
    pub failed: Option<SharedString>,
}

impl EventEmitter<WorkOver> for Store {}

/// Work that the page of a kind shows at once.
#[derive(Clone)]
pub struct InSight(pub &'static str, pub Entity<Work>);

impl EventEmitter<InSight> for Store {}

type AskDocker = Box<dyn FnOnce(&Engine) -> io::Result<()> + Send>;

/// Something the engine is asked to do.
pub enum Deed {
    Action(Action),
    Docker(AskDocker),
}

impl Deed {
    /// Asks Docker itself, on a thread of its own. This wakes the VM.
    pub fn docker(ask: impl FnOnce(&Engine) -> io::Result<()> + Send + 'static) -> Self {
        Self::Docker(Box::new(ask))
    }
}

impl From<Action> for Deed {
    fn from(action: Action) -> Self {
        Self::Action(action)
    }
}

/// How long quitting waits for a connection to end. GPUI has 200 ms for all that quitting does.
const LEAVES: Duration = Duration::from_millis(180);

pub struct Store {
    live: Option<Live>,
    /// Where it is, for one on another computer.
    address: Option<Address>,
    /// Whether the user was sent to a terminal for what `ssh` has to ask.
    in_a_terminal: bool,
    /// What `ssh` asks now.
    asked: Option<Entity<Asked>>,
    #[cfg(test)]
    pub answers: Vec<(u64, bool)>,
    snapshot: Snapshot,
    start: Start,
    /// Whether the first start waits for the user ([`daemon::may_ask`]).
    waits: bool,
    /// Why terminals or Docker may be without hideCore, though it runs.
    unfinished: Option<String>,
    /// What is being done, such as `Stopping`, by the kind of item and its ID.
    doing: HashMap<(&'static str, String), &'static str>,
    /// Work under way, or that failed and was not dismissed, by the kind whose page
    /// shows it.
    works: Vec<(&'static str, Entity<Work>)>,
    /// What the settings have under way that would end with the app.
    ends_with_the_app: BTreeSet<&'static str>,
    _news: Task<()>,
}

impl Store {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (tell, told) = news();
        let live = Paths::current().map(|paths| Live::start(Sockets::of(&paths), tell));
        // Opening the app starts hideCore. What stops later stays stopped
        // until it is asked for: `hidecore stop` is not undone by a window.
        // Without a package nobody has installed anything yet: the first time, the
        // welcome says what a start does, and the user starts it.
        let waits = daemon::may_ask() && !Remembered::get(cx).welcomed;
        cx.spawn(async move |this, cx| {
            let missing = cx.background_spawn(async { daemon::is_missing() }).await;
            let begin = match (missing, waits) {
                (true, true) => Self::wait_for_the_user,
                (true, false) => Self::start_daemon,
                (false, _) => Self::set_up,
            };
            let _ = this.update(cx, begin);
        })
        .detach();
        quit::follow(cx.weak_entity(), cx);
        Self {
            live,
            address: None,
            in_a_terminal: false,
            asked: None,
            #[cfg(test)]
            answers: Vec::new(),
            snapshot: Snapshot::default(),
            start: Start::NotAsked,
            waits: false,
            unfinished: None,
            doing: HashMap::new(),
            works: Vec::new(),
            ends_with_the_app: BTreeSet::new(),
            _news: Self::follow_news(told, cx),
        }
    }

    /// The Docker at `address`, for as long as this is there.
    pub fn far(name: &str, address: Address, cx: &mut Context<Self>) -> Self {
        quit::follow(cx.weak_entity(), cx);
        cx.on_app_quit(|this, cx| {
            let ending = this.live.as_ref().and_then(Live::end);
            cx.background_spawn(async move {
                if let Some(ending) = ending {
                    ending.wait(LEAVES);
                }
            })
        })
        .detach();
        let (tell, told) = news();
        let live = Paths::current()
            .ok_or_else(|| io::Error::other("there is no home folder"))
            .and_then(|paths| {
                let within = remote::folder(&paths);
                Live::far(name, address.clone(), &within, tell)
            });
        let snapshot = match &live {
            Ok(live) => live.snapshot(),
            Err(error) => Snapshot {
                far: Some(Far {
                    name: name.to_owned(),
                    connection: State::Stuck(Stuck::Other(error.to_string())),
                    seen: None,
                }),
                ..Snapshot::default()
            },
        };
        Self {
            live: live.ok(),
            address: Some(address),
            in_a_terminal: false,
            asked: None,
            #[cfg(test)]
            answers: Vec::new(),
            snapshot,
            start: Start::NotAsked,
            waits: false,
            unfinished: None,
            doing: HashMap::new(),
            works: Vec::new(),
            ends_with_the_app: BTreeSet::new(),
            _news: Self::follow_news(told, cx),
        }
    }

    fn follow_news(mut told: mpsc::Receiver<()>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while told.next().await.is_some() {
                let updated = this.update(cx, |this: &mut Self, cx| {
                    if let Some(live) = &this.live {
                        let before = std::mem::replace(&mut this.snapshot, live.snapshot());
                        let answers = this.snapshot.engine.is_some();
                        // A daemon may answer after its start was given up: it was
                        // slow, or the user allowed it only then.
                        if before.engine.is_none()
                            && answers
                            && matches!(this.start, Start::Failed(_))
                        {
                            this.start = Start::NotAsked;
                            this.set_up(cx);
                        }
                    }
                    this.show_question(cx);
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
        })
    }

    /// Has the question that is asked now in the window, with a field of its own.
    fn show_question(&mut self, cx: &mut Context<Self>) {
        let connection = self.elsewhere().map(|far| far.connection.clone());
        let Some(State::Asking(question)) = connection else {
            self.asked = None;
            return;
        };
        let asked = self.asked.as_ref();
        if asked.is_some_and(|asked| asked.read(cx).is_about(&question)) {
            return;
        }
        self.asked = None;
        let this = cx.weak_entity();
        shown::in_window(cx, move |window, cx| {
            let _ = this.update(cx, |this, cx| {
                // It may have been answered or given up while there was no window.
                let now = this.elsewhere().map(|far| &far.connection);
                let shows = this.asked.is_some();
                if !shows && now == Some(&State::Asking(question.clone())) {
                    let store = cx.weak_entity();
                    this.asked = Some(cx.new(|cx| Asked::new(store, question, window, cx)));
                    cx.notify();
                }
            });
        });
    }

    pub fn asked(&self) -> Option<&Entity<Asked>> {
        self.asked.as_ref()
    }

    /// What the user says to a question. With `None` they give it up.
    pub fn answer(&mut self, id: u64, answer: Option<Answer>) {
        #[cfg(test)]
        self.answers.push((id, answer.is_some()));
        if let Some(live) = &self.live {
            live.answer(id, answer);
        }
    }

    /// What `snapshot` says, with no engine to ask for anything.
    #[cfg(test)]
    pub fn for_a_test(snapshot: Snapshot, _: &mut Context<Self>) -> Self {
        Self {
            live: None,
            address: None,
            in_a_terminal: false,
            asked: None,
            #[cfg(test)]
            answers: Vec::new(),
            snapshot,
            start: Start::NotAsked,
            waits: false,
            unfinished: None,
            doing: HashMap::new(),
            works: Vec::new(),
            ends_with_the_app: BTreeSet::new(),
            _news: Task::ready(()),
        }
    }

    /// As if the engine had news.
    #[cfg(test)]
    pub fn hear_for_a_test(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        self.snapshot = snapshot;
        self.show_question(cx);
        cx.notify();
    }

    /// As if something were being done to an item.
    #[cfg(test)]
    pub fn begin_for_a_test(&mut self, kind: &'static str, id: &str, doing: &'static str) {
        self.doing.insert((kind, id.to_owned()), doing);
    }

    /// How far starting the daemon from here has come.
    pub fn start(&self) -> &Start {
        &self.start
    }

    /// Whether hideCore has never started and the user is to say when.
    pub fn waits(&self) -> bool {
        self.waits
    }

    pub fn wait_for_the_user(&mut self, cx: &mut Context<Self>) {
        self.waits = true;
        cx.notify();
    }

    /// The user goes on to the app: what waited for them starts.
    pub fn go_on(&mut self, cx: &mut Context<Self>) {
        if self.waits {
            self.start_daemon(cx);
        }
    }

    /// Starts the daemon, where the app can: only in its bundle.
    pub fn start_daemon(&mut self, cx: &mut Context<Self>) {
        self.run_daemon(daemon::start, cx);
    }

    /// Why the last [`Self::set_up`] failed.
    pub fn unfinished(&self) -> Option<&String> {
        self.unfinished.as_ref()
    }

    /// Finishes what an earlier start may have left undone. The daemon runs: only what
    /// goes wrong shows.
    fn set_up(&mut self, cx: &mut Context<Self>) {
        let Some(command) = daemon::command() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let ended = cx.background_spawn(async move { daemon::set_up(&command) });
            let problem = ended.await.err().map(|error| error.to_string());
            if let Some(problem) = &problem {
                log::error!("could not finish setting up hideCore: {problem}");
            }
            let _ = this.update(cx, |this, cx| {
                this.unfinished = problem;
                cx.notify();
            });
        })
        .detach();
    }

    /// Stops the daemon and starts it again, which applies the settings.
    pub fn restart_daemon(&mut self, cx: &mut Context<Self>) {
        self.run_daemon(daemon::restart, cx);
    }

    /// The settings make sense now: what could not start for them is no news any more.
    pub fn settings_are_right(&mut self, cx: &mut Context<Self>) {
        if matches!(&self.start, Start::Failed(problem) if problem.settings.is_some()) {
            self.start = Start::NotAsked;
            cx.notify();
        }
    }

    /// As if it could not start.
    #[cfg(test)]
    pub fn fail_for_a_test(&mut self, problem: Problem, cx: &mut Context<Self>) {
        self.start = Start::Failed(problem);
        cx.notify();
    }

    fn run_daemon(&mut self, how: fn(&Path) -> io::Result<()>, cx: &mut Context<Self>) {
        let Some(command) = daemon::command().filter(|_| self.start != Start::Going) else {
            return;
        };
        self.start = Start::Going;
        self.waits = false;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let ended = cx.background_spawn(async move {
                how(&command).map_err(|error| {
                    log::error!("could not start hideCore: {error}");
                    Problem::of(&error)
                })
            });
            let ended = ended.await;
            let _ = this.update(cx, |this, cx| {
                this.start = match ended {
                    Ok(()) => Start::NotAsked,
                    Err(problem) => Start::Failed(problem),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// The other computer that this is of. `None` for this one.
    pub fn elsewhere(&self) -> Option<&Far> {
        self.snapshot.far.as_ref()
    }

    /// Whether anything can be asked of the engine. The one of this computer is woken for it;
    /// another computer has to be connected.
    pub fn can_act(&self) -> bool {
        let far = self.elsewhere();
        far.is_none_or(|far| far.connection == State::Connected)
    }

    /// `text` with the computer that it is about, if that is another one: `Delete web-1 on
    /// nas?`. Every question and what loses something says it this way.
    pub fn on_it(&self, text: &str) -> String {
        let Some(far) = self.elsewhere() else {
            return text.to_owned();
        };
        let end = text.strip_suffix(['?', '…']).unwrap_or(text).len();
        format!("{} on {}{}", &text[..end], far.name, &text[end..])
    }

    /// Whether the user has to hear of something that goes on here, or that failed.
    pub fn has_news(&self) -> bool {
        !self.doing.is_empty() || !self.works.is_empty()
    }

    /// Ends the connection to another computer. What failed there can still be read.
    pub fn hang_up(&mut self) {
        self.asked = None;
        self.live = None;
    }

    /// Somebody looks at another computer again, maybe after a while.
    pub fn look(&mut self) {
        // The user comes back from the terminal, where they may have let `ssh` in.
        if std::mem::take(&mut self.in_a_terminal) {
            return self.try_again();
        }
        if let Some(live) = &self.live {
            live.look();
        }
    }

    /// Connects to another computer now, whatever was wrong.
    pub fn try_again(&self) {
        if let Some(live) = &self.live {
            live.try_again();
        }
    }

    /// Has the user's `ssh` connect in a terminal, where it can ask.
    pub fn open_terminal(&mut self, cx: &mut Context<Self>) {
        let Some(address) = self.address.clone() else {
            return;
        };
        self.in_a_terminal = true;
        if let Some(asked) = self.asked.clone() {
            self.answer(asked.read(cx).id(), None);
        }
        let opened = self.act(Action::OpenShell(Place::Server(address)));
        cx.spawn(async move |this, cx| {
            if let Err(error) = opened.await {
                log::error!("could not open a terminal: {error}");
                let _ = this.update(cx, |this, cx| {
                    this.snapshot.problem = Some(format!("Could not open a terminal: {error}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    /// `None` for a user without a home folder, who has no daemon either.
    pub fn live(&self) -> Option<&Live> {
        self.live.as_ref()
    }

    /// What is being done to an item, for all who show it.
    pub fn doing(&self, kind: &'static str, id: &str) -> Option<&'static str> {
        self.doing.get(&(kind, id.to_owned())).copied()
    }

    /// Whether anything is being done: to an item, or as work that takes time.
    pub fn is_busy(&self, cx: &App) -> bool {
        let mut works = self.works.iter();
        !self.doing.is_empty()
            || !self.ends_with_the_app.is_empty()
            || works.any(|(_, work)| !work.read(cx).is_over())
    }

    /// The work that is not over, as the user knows it.
    pub fn under_way(&self, cx: &App) -> Vec<String> {
        let works = self.works.iter().map(|(_, work)| work.read(cx));
        let going = works.filter(|work| !work.is_over());
        let mut going: Vec<_> = going.map(|work| work.doing().to_string()).collect();
        let others = self.ends_with_the_app.iter();
        going.extend(others.map(|what| (*what).to_owned()));
        going
    }

    /// Says whether something of the settings is under way that would end with the app.
    pub fn ends_with_the_app(&mut self, what: &'static str, ends: bool, cx: &mut Context<Self>) {
        let changed = match ends {
            true => self.ends_with_the_app.insert(what),
            false => self.ends_with_the_app.remove(what),
        };
        if changed {
            cx.notify();
        }
    }

    /// Begins work that takes time. It goes on while something else shows, and the page of
    /// `kind` can show it: [`List::show_work`](crate::list::List::show_work).
    pub fn begin(&mut self, kind: &'static str, job: Job, cx: &mut Context<Self>) -> Entity<Work> {
        let sockets = self.live.as_ref().map(Live::sockets);
        let job = match self.elsewhere() {
            Some(far) => job.on(&far.name),
            None => job,
        };
        let work = cx.new(|cx| Work::begin(job, sockets, cx));
        self.follow(kind, work.clone(), cx);
        work
    }

    /// Has work of a page among what goes on, until nobody needs to hear of it.
    pub fn follow(&mut self, kind: &'static str, work: Entity<Work>, cx: &mut Context<Self>) {
        let mut told = false;
        cx.observe(&work, move |this, work, cx| {
            let one = work.read(cx);
            if let (false, Some((took, failed))) = (told, one.end()) {
                told = true;
                let doing = one.doing().clone();
                cx.emit(WorkOver {
                    kind,
                    doing,
                    took,
                    failed,
                });
            }
            // Whoever shows it keeps it for as long as that.
            if work.read(cx).is_forgotten() {
                this.works.retain(|(_, one)| *one != work);
            }
            // Not a change of the store: every list would be read again for each word.
            cx.emit(WorkNews);
        })
        .detach();
        self.works.push((kind, work));
        cx.emit(WorkNews);
    }

    /// [`Self::begin`], shown by the page of `kind` as if it had begun it: for what was asked
    /// for first, such as where a file goes.
    pub fn begin_in_sight(&mut self, kind: &'static str, job: Job, cx: &mut Context<Self>) {
        let work = self.begin(kind, job, cx);
        cx.emit(InSight(kind, work));
    }

    /// The work of a page, the oldest first.
    pub fn works(&self, kind: &'static str) -> impl Iterator<Item = &Entity<Work>> {
        let of_kind = self.works.iter().filter(move |(of, _)| *of == kind);
        of_kind.map(|(_, work)| work)
    }

    /// Does `deed` to an item, which is `doing` meanwhile; the task ends with it.
    pub fn act_on(
        &mut self,
        kind: &'static str,
        id: String,
        doing: &'static str,
        deed: Deed,
        cx: &mut Context<Self>,
    ) -> Task<io::Result<()>> {
        let done = self.act(deed);
        self.doing.insert((kind, id.clone()), doing);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = done.await;
            let _ = this.update(cx, |this, cx| {
                this.doing.remove(&(kind, id));
                cx.notify();
            });
            result
        })
    }

    /// Does `deed`; the task ends with it.
    pub fn act<D: Into<Deed>>(&self, deed: D) -> impl Future<Output = io::Result<()>> + use<D> {
        let (tell, done) = answer();
        match (&self.live, deed.into()) {
            (Some(live), Deed::Action(action)) => live.act(action, tell),
            (Some(live), Deed::Docker(ask)) => live.docker(ask, tell),
            (None, _) => drop(tell),
        }
        done
    }

    /// What the engine's disk takes and holds. This wakes the engine.
    pub fn disk_use(&self) -> impl Future<Output = io::Result<DiskUse>> + 'static {
        let (tell, done) = answer();
        if let Some(live) = &self.live {
            live.disk_use(tell);
        }
        done
    }

    /// What the cluster takes on the disk, if there is one. This does not wake the engine.
    pub fn cluster_room(&self) -> impl Future<Output = io::Result<Option<Room>>> + 'static {
        let (tell, done) = answer();
        if let Some(live) = &self.live {
            live.cluster_room(tell);
        }
        done
    }

    /// Asks Docker for something that has an answer. This wakes the VM.
    pub fn docker<T: Send + 'static>(
        &self,
        ask: impl FnOnce(&Engine) -> io::Result<T> + Send + 'static,
    ) -> impl Future<Output = io::Result<T>> + 'static {
        let (tell, done) = answer();
        if let Some(live) = &self.live {
            live.docker(ask, tell);
        }
        done
    }

    /// What nothing uses now.
    pub fn unused(&self, what: What) -> impl Future<Output = io::Result<Vec<Unused>>> + 'static {
        let (tell, done) = answer();
        if let Some(live) = &self.live {
            live.unused(what, tell);
        }
        done
    }
}

/// Tells of news, from any thread, and hears of it.
fn news() -> (impl Fn() + Send + Sync + 'static, mpsc::Receiver<()>) {
    // Room for one: news that nobody took yet is no news again.
    let (tell, told) = mpsc::channel(0);
    let tell = Mutex::new(tell);
    let tell = move || {
        let _ = tell.lock().expect("never poisoned").try_send(());
    };
    (tell, told)
}

/// What a thread tells, and the waiting for it.
fn answer<T: Send + 'static>() -> (
    impl FnOnce(io::Result<T>) + Send + 'static,
    impl Future<Output = io::Result<T>> + 'static,
) {
    let (tell, done) = oneshot::channel();
    let tell = move |result| {
        let _ = tell.send(result);
    };
    let done = async move {
        done.await
            .unwrap_or_else(|_| Err(io::Error::other("hideCore has no place on this system")))
    };
    (tell, done)
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use hidecore_core::config::Wrong;

    use super::*;

    #[gpui::test]
    fn a_file_that_is_right_again_ends_the_reason(cx: &mut TestAppContext) {
        let store = cx.new(|cx| Store::for_a_test(Snapshot::default(), cx));
        let mut problem = Problem {
            text: "WSL does not answer".into(),
            settings: None,
        };
        for by_the_file in [false, true] {
            problem.settings = by_the_file.then(|| Wrong {
                path: "config.toml".into(),
                line: None,
                problem: "unknown field".into(),
            });
            store.update(cx, |store, cx| {
                store.fail_for_a_test(problem.clone(), cx);
                store.settings_are_right(cx);
                // Any other is as true as before.
                assert_eq!(*store.start() == Start::NotAsked, by_the_file);
            });
        }
    }
}
