//! The live picture, as GPUI entities follow it: [`Store`] notifies whoever
//! observes it when there is news.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::Mutex;

use futures::StreamExt;
use futures::channel::{mpsc, oneshot};
use gpui::{AppContext as _, Context, Task};
use hidecore_client::live::{Action, Live, Snapshot, Sockets};
use hidecore_core::paths::Paths;

use crate::daemon::{self, Start};
use crate::list::Verb;

pub struct Store {
    live: Option<Live>,
    snapshot: Snapshot,
    start: Start,
    /// Why terminals or Docker may be without hideCore, though it runs.
    unfinished: Option<String>,
    /// What is being done, by the kind of item and its ID.
    doing: HashMap<(&'static str, String), Verb>,
    _news: Task<()>,
}

impl Store {
    pub fn new(cx: &mut Context<Self>) -> Self {
        // Room for one: news that nobody took yet is no news again.
        let (tell, mut told) = mpsc::channel(0);
        let tell = Mutex::new(tell);
        let live = Paths::current().map(|paths| {
            Live::start(Sockets::of(&paths), move || {
                let _ = tell.lock().expect("never poisoned").try_send(());
            })
        });
        let news = cx.spawn(async move |this, cx| {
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
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
        });
        // Opening the app starts hideCore. What stops later stays stopped
        // until it is asked for: `hidecore stop` is not undone by a window.
        cx.spawn(async move |this, cx| {
            let missing = cx.background_spawn(async { daemon::is_missing() }).await;
            let begin = if missing {
                Self::start_daemon
            } else {
                Self::set_up
            };
            let _ = this.update(cx, begin);
        })
        .detach();
        Self {
            live,
            snapshot: Snapshot::default(),
            start: Start::NotAsked,
            unfinished: None,
            doing: HashMap::new(),
            _news: news,
        }
    }

    /// How far starting the daemon from here has come.
    pub fn start(&self) -> &Start {
        &self.start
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

    fn run_daemon(&mut self, how: fn(&Path) -> io::Result<()>, cx: &mut Context<Self>) {
        let Some(command) = daemon::command().filter(|_| self.start != Start::Going) else {
            return;
        };
        self.start = Start::Going;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let ended = cx.background_spawn(async move { how(&command) }).await;
            let _ = this.update(cx, |this, cx| {
                this.start = match ended {
                    Ok(()) => Start::NotAsked,
                    Err(error) => {
                        log::error!("could not start hideCore: {error}");
                        Start::Failed(error.to_string())
                    }
                };
                cx.notify();
            });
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
    pub fn doing(&self, kind: &'static str, id: &str) -> Option<Verb> {
        self.doing.get(&(kind, id.to_owned())).copied()
    }

    /// Does `action`, which is `verb` for an item; the task ends with it.
    pub fn act_on(
        &mut self,
        kind: &'static str,
        id: String,
        verb: Verb,
        action: Action,
        cx: &mut Context<Self>,
    ) -> Task<io::Result<()>> {
        let done = self.act(action);
        self.doing.insert((kind, id.clone()), verb);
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

    /// Does `action`; the task ends with it.
    pub fn act(&self, action: Action) -> impl Future<Output = io::Result<()>> + use<> {
        let (tell, done) = oneshot::channel();
        if let Some(live) = &self.live {
            live.act(action, move |result| {
                let _ = tell.send(result);
            });
        }
        async move {
            done.await
                .unwrap_or_else(|_| Err(io::Error::other("hideCore has no place on this system")))
        }
    }
}
