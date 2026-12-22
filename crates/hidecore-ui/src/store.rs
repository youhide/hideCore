//! The live picture, as GPUI entities follow it: [`Store`] notifies whoever
//! observes it when there is news.

use std::io;
use std::sync::Mutex;

use futures::StreamExt;
use futures::channel::{mpsc, oneshot};
use gpui::{AppContext as _, Context, Task};
use hidecore_client::live::{Action, Live, Snapshot, Sockets};
use hidecore_core::paths::Paths;

use crate::daemon::{self, Start};

pub struct Store {
    live: Option<Live>,
    snapshot: Snapshot,
    start: Start,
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
                        this.snapshot = live.snapshot();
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
            if cx.background_spawn(async { daemon::is_missing() }).await {
                let _ = this.update(cx, Self::start_daemon);
            }
        })
        .detach();
        Self {
            live,
            snapshot: Snapshot::default(),
            start: Start::NotAsked,
            _news: news,
        }
    }

    /// How far starting the daemon from here has come.
    pub fn start(&self) -> &Start {
        &self.start
    }

    /// Starts the daemon, where the app can: only in its bundle.
    pub fn start_daemon(&mut self, cx: &mut Context<Self>) {
        let Some(command) = daemon::command().filter(|_| self.start != Start::Going) else {
            return;
        };
        self.start = Start::Going;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let ended = cx
                .background_spawn(async move { daemon::start(&command) })
                .await;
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
