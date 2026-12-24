//! The Docker engines of other computers (ADR 0039): Docker's own contexts over SSH, and
//! which of them the user has in the sidebar. Without any there, nothing is read.

use gpui::{App, AppContext, Context, Task};
use hidecore_client::context::{self, Engine};
use hidecore_client::remote::Address;

use crate::remembered::Remembered;

#[derive(Default)]
pub struct Engines {
    /// `None` until they are read.
    all: Option<Vec<Engine>>,
    reading: Option<Task<()>>,
}

impl Engines {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut this = Self::default();
        this.read_if_used(cx);
        this
    }

    /// Reads Docker's contexts again, away from the window.
    pub fn read(&mut self, cx: &mut Context<Self>) {
        // Its way to the servers is not there yet.
        if cfg!(windows) {
            return;
        }
        self.reading = Some(cx.spawn(async move |this, cx| {
            let all = cx.background_spawn(async {
                let home = std::env::home_dir()?;
                Some(context::engines(&context::docker_config(&home)))
            });
            let all = Some(all.await.unwrap_or_default());
            let _ = this.update(cx, |this, cx| {
                if this.all != all {
                    this.all = all;
                    cx.notify();
                }
            });
        }));
    }

    pub fn read_if_used(&mut self, cx: &mut Context<Self>) {
        if !Remembered::get(cx).engines.is_empty() {
            self.read(cx);
        }
    }

    pub fn all(&self) -> &[Engine] {
        self.all.as_deref().unwrap_or_default()
    }

    /// Those that the sidebar offers, each with where it is.
    pub fn in_use(&self, cx: &App) -> Vec<(String, Address)> {
        let used = self.all().iter().filter(|one| is_used(&one.name, cx));
        let used = used.filter_map(|one| Some((one.name.clone(), one.address.clone().ok()?)));
        used.collect()
    }

    /// Has the sidebar offer one, or not any more.
    pub fn set_used(&mut self, name: &str, used: bool, cx: &mut Context<Self>) {
        if is_used(name, cx) != used {
            Remembered::change(cx, |remembered| {
                remembered.engines.retain(|one| one != name);
                if used {
                    remembered.engines.push(name.to_owned());
                }
            });
        }
        cx.notify();
    }
}

pub fn is_used(name: &str, cx: &App) -> bool {
    let used = &Remembered::get(cx).engines;
    used.iter().any(|one| one == name)
}
