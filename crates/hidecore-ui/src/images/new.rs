//! Pulling an image: its name, and for which processor. Or one comes from a file.

use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, IntoElement, Render, SharedString,
    Subscription, Window, div, prelude::*,
};
use hidecore_client::images::Name;

use super::{Images, file, pull, pull_over};
use crate::form::{self, Content, Form, FormEvent};
use crate::list::Kind;
use crate::pane::group;
use crate::shown;
use crate::store::Store;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::widgets::{button, main_button, segmented};

/// The processors an image can be for, as Docker calls them. Without one it is this
/// computer's.
pub const PROCESSORS: [(Option<&str>, &str); 3] = [
    (None, "This computer's"),
    (Some("linux/amd64"), "Intel or AMD"),
    (Some("linux/arm64"), "ARM"),
];

pub struct NewImage {
    store: Entity<Store>,
    name: Entity<TextField>,
    processor: Option<&'static str>,
    problem: Option<SharedString>,
    _name: Subscription,
}

impl EventEmitter<FormEvent> for NewImage {}

impl Form for NewImage {
    fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| TextField::new("", "Such as nginx or postgres:18", window, cx));
        Self {
            _name: shown::subscribe(&name, cx, Self::heard),
            store,
            name,
            processor: None,
            problem: None,
        }
    }

    fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |name, cx| name.focus(window, cx));
    }
}

impl NewImage {
    #[cfg(test)]
    pub fn problem(&self) -> Option<SharedString> {
        self.problem.clone()
    }

    fn heard(
        &mut self,
        name: &Entity<TextField>,
        event: &TextFieldEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextFieldEvent::Edited => {
                self.problem = None;
                cx.notify();
            }
            // Enter, and not the keyboard that went elsewhere.
            TextFieldEvent::Confirmed if name.read(cx).has_keyboard(window) => {
                self.pull(window, cx);
            }
            TextFieldEvent::Confirmed => {}
            TextFieldEvent::Cancelled => cx.emit(FormEvent::Close),
        }
    }

    fn pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = match Name::parse(self.name.read(cx).text()) {
            Ok(name) => name,
            Err(problem) => {
                self.problem = Some(problem.into());
                return cx.notify();
            }
        };
        let images = &self.store.read(cx).snapshot().images;
        if name.holder(images).is_none() {
            return self.begin(&name, cx);
        }
        let yes = pull_over(&name.to_string(), window, cx);
        cx.spawn(async move |this, cx| {
            if yes.await {
                let _ = this.update(cx, |this, cx| this.begin(&name, cx));
            }
        })
        .detach();
    }

    fn begin(&mut self, name: &Name, cx: &mut Context<Self>) {
        let job = pull(name, self.processor);
        let work = self
            .store
            .update(cx, |store, cx| store.begin(Images::NAME, job, cx));
        cx.emit(FormEvent::Began(work));
    }
}

impl Render for NewImage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        const PROCESSOR: &str = "Processor";
        let colors = Colors::get(cx);
        let about = |text: &'static str| div().text_xs().text_color(colors.muted).child(text);
        let this = cx.weak_entity();
        let choose = move |processor: Option<&'static str>, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                this.processor = processor;
                cx.notify();
            });
        };
        let processors = segmented(PROCESSOR, &PROCESSORS, self.processor, choose, colors);
        let load = cx.listener(|this, _: &ClickEvent, _, cx| file::ask_and_load(&this.store, cx));
        let load = button("load", "Load from File…", colors).on_click(load);
        let groups = vec![
            form::field(
                "Name",
                &self.name,
                "From Docker Hub, unless another registry is before it, as in ghcr.io/ana/shop:1.",
                colors,
            ),
            group(PROCESSOR, colors)
                .child(div().flex().child(processors))
                .child(about(
                    "Images for the other processor run too, slower. Not every image is there for \
                     both.",
                )),
            group("From a file", colors)
                .child(div().flex().child(load))
                .child(about("One that an image was saved to, here or elsewhere.")),
        ];
        let pull = cx.listener(|this, _: &ClickEvent, window, cx| this.pull(window, cx));
        let foot = div().child(main_button("pull", "Pull", colors).on_click(pull));
        form::frame(
            "Pull an image".into(),
            self.problem.clone(),
            Content::Groups(groups),
            Some(foot),
            window,
            cx,
        )
    }
}
