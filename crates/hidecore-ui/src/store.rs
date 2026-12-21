//! The live picture, as GPUI entities follow it: [`Store`] notifies whoever
//! observes it when there is news.

use std::io;
use std::sync::Mutex;

use futures::StreamExt;
use futures::channel::{mpsc, oneshot};
use gpui::{Context, Task};
use hidecore_client::live::{Action, Live, Snapshot, Sockets};
use hidecore_core::paths::Paths;

pub struct Store {
    live: Option<Live>,
    snapshot: Snapshot,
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
        Self {
            live,
            snapshot: Snapshot::default(),
            _news: news,
        }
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
