//! Another name for a container, beside the list.

use gpui::{
    ClickEvent, Context, Entity, EventEmitter, IntoElement, Render, SharedString, Subscription,
    Window, div, prelude::*, px,
};
use hidecore_client::containers;

use crate::form::{self, Content, FormEvent};
use crate::shown;
use crate::store::Store;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::widgets::{main_button, spinner};

pub struct Rename {
    store: Entity<Store>,
    id: String,
    old: String,
    name: Entity<TextField>,
    going: bool,
    problem: Option<SharedString>,
    _name: Subscription,
}

impl EventEmitter<FormEvent> for Rename {}

impl Rename {
    pub fn new(
        store: Entity<Store>,
        id: String,
        old: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| TextField::new(&old, "Name of the container", window, cx));
        name.update(cx, |name, cx| name.focus(window, cx));
        Self {
            _name: shown::subscribe(&name, cx, Self::heard),
            store,
            id,
            old,
            name,
            going: false,
            problem: None,
        }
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
            TextFieldEvent::Confirmed if name.read(cx).has_keyboard(window) => self.rename(cx),
            TextFieldEvent::Confirmed => {}
            TextFieldEvent::Cancelled => cx.emit(FormEvent::Close),
        }
    }

    fn rename(&mut self, cx: &mut Context<Self>) {
        let name = self.name.read(cx).text().trim().to_owned();
        if self.going {
            return;
        }
        if name.is_empty() {
            self.problem = Some("It needs a name.".into());
            return cx.notify();
        }
        // Docker takes its own name for another's.
        if name == self.old {
            return cx.emit(FormEvent::Close);
        }
        let id = self.id.clone();
        let renamed = self
            .store
            .read(cx)
            .docker(move |engine| containers::rename(engine, &id, &name));
        (self.going, self.problem) = (true, None);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let renamed = renamed.await;
            let _ = this.update(cx, |this, cx| {
                this.going = false;
                match renamed {
                    Ok(()) => cx.emit(FormEvent::Made(this.id.clone())),
                    Err(error) => {
                        this.problem = Some(format!("Could not rename it: {error}").into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for Rename {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let name = form::field(
            "Name",
            &self.name,
            "Others in the same network find it by its new name too.",
            colors,
        );
        let foot = if self.going {
            let turning = spinner(px(16.), colors.accent);
            div().h(px(32.)).flex().items_center().child(turning)
        } else {
            let rename = cx.listener(|this, _: &ClickEvent, _, cx| this.rename(cx));
            div().child(main_button("rename", "Rename", colors).on_click(rename))
        };
        form::frame(
            self.store
                .read(cx)
                .on_it(&format!("Rename {}", self.old))
                .into(),
            self.problem.clone(),
            Content::Groups(vec![name]),
            Some(foot),
            window,
            cx,
        )
    }
}
