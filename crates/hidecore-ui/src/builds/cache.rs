//! The cache that all builds share: how large it is, and clearing it.

use gpui::{
    ClickEvent, Context, Entity, EventEmitter, IntoElement, Render, SharedString, Task, Window,
    div, prelude::*,
};
use hidecore_client::new_build::{self, Cache};
use hidecore_client::show::Size;

use super::Builds;
use crate::engine;
use crate::form::{self, Content, FormEvent};
use crate::list::Kind;
use crate::pane::{group, pair};
use crate::store::Store;
use crate::theme::Colors;
use crate::widgets::danger_button;
use crate::work::Job;

pub struct CachePane {
    store: Entity<Store>,
    found: Option<Result<Cache, SharedString>>,
    _reading: Task<()>,
}

impl EventEmitter<FormEvent> for CachePane {}

impl CachePane {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let found = store.read(cx).docker(new_build::cache);
        let reading = cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |this: &mut Self, cx| this.show(found, cx));
        });
        Self {
            store,
            found: None,
            _reading: reading,
        }
    }

    pub(super) fn show(&mut self, found: std::io::Result<Cache>, cx: &mut Context<Self>) {
        self.found = Some(found.map_err(|error| error.to_string().into()));
        cx.notify();
    }

    /// What is lost was said here.
    fn clear(&mut self, cx: &mut Context<Self>) {
        let job = Job::docker(
            "Clearing the build cache",
            "clear the build cache",
            new_build::clear_cache,
        );
        let work = self
            .store
            .update(cx, |store, cx| store.begin(Builds::NAME, job, cx));
        cx.emit(FormEvent::Began(work));
    }
}

impl Render for CachePane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let message = |title: &'static str, text: SharedString| {
            Content::Whole(engine::message(title, text, colors).into_any_element())
        };
        let mut foot = None;
        let content = match &self.found {
            None => Content::Whole(engine::waiting("Asking Docker", "", colors)),
            Some(Err(problem)) => message("Docker did not say", problem.clone()),
            Some(Ok(cache)) if cache.size == 0 => {
                message("The cache is empty", "What is built next fills it.".into())
            }
            Some(Ok(cache)) => {
                let clear = cx.listener(|this, _: &ClickEvent, _, cx| this.clear(cx));
                let clear = danger_button("clear-cache", "Clear Cache", colors).on_click(clear);
                foot = Some(div().child(clear));
                let word =
                    |text: &'static str| div().text_xs().text_color(colors.muted).child(text);
                let own = format!("at least {}", Size(cache.own));
                Content::Groups(vec![
                    group("Space", colors)
                        .child(pair("In the cache", Size(cache.size).to_string(), colors))
                        .child(pair("Comes back", own, colors))
                        .child(word("The rest is in images too, and comes back with them.")),
                    group("What is lost", colors).child(word(
                        "The next build of every folder does all of its steps again, and \
                         downloads again what they need. The images and the list of builds stay.",
                    )),
                ])
            }
        };
        form::frame("Build cache".into(), None, content, foot, window, cx)
    }
}
