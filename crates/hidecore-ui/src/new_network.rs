//! Making a network: its name, its addresses, and whether it reaches outside.

use gpui::{
    ClickEvent, Context, Entity, EventEmitter, IntoElement, Render, SharedString, Subscription,
    Window, div, prelude::*, px,
};
use hidecore_client::networks::{self, NewNetwork as Asked};

use crate::form::{self, Content, Form, FormEvent};
use crate::shown;
use crate::store::Store;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::widgets::{main_button, spinner};

pub struct NewNetwork {
    store: Entity<Store>,
    name: Entity<TextField>,
    subnet: Entity<TextField>,
    outside: bool,
    /// Docker is asked for it now.
    creating: bool,
    problem: Option<SharedString>,
    _fields: [Subscription; 2],
}

impl EventEmitter<FormEvent> for NewNetwork {}

impl Form for NewNetwork {
    fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| TextField::new("", "Name of the network", window, cx));
        let subnet = cx.new(|cx| TextField::new("", "Chosen by Docker", window, cx));
        Self {
            _fields: [&name, &subnet].map(|field| shown::subscribe(field, cx, Self::heard)),
            store,
            name,
            subnet,
            outside: true,
            creating: false,
            problem: None,
        }
    }

    fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |name, cx| name.focus(window, cx));
    }
}

impl NewNetwork {
    #[cfg(test)]
    pub fn problem(&self) -> Option<SharedString> {
        self.problem.clone()
    }

    fn heard(
        &mut self,
        field: &Entity<TextField>,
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
            TextFieldEvent::Confirmed if field.read(cx).has_keyboard(window) => self.create(cx),
            TextFieldEvent::Confirmed => {}
            TextFieldEvent::Cancelled => cx.emit(FormEvent::Close),
        }
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        let text = |field: &Entity<TextField>| field.read(cx).text().trim().to_owned();
        let (name, subnet) = (text(&self.name), text(&self.subnet));
        if self.creating {
            return;
        }
        if name.is_empty() {
            self.problem = Some("It needs a name.".into());
            return cx.notify();
        }
        let new = Asked {
            name,
            subnet: (!subnet.is_empty()).then_some(subnet),
            internal: !self.outside,
        };
        let made = self
            .store
            .read(cx)
            .docker(move |engine| networks::create(engine, &new));
        (self.creating, self.problem) = (true, None);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let made = made.await;
            let _ = this.update(cx, |this, cx| {
                this.creating = false;
                match made {
                    Ok(id) => cx.emit(FormEvent::Made(id)),
                    Err(error) => {
                        this.problem = Some(format!("Could not create it: {error}").into());
                        cx.emit(FormEvent::Failed);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for NewNetwork {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let outside = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.outside = !this.outside;
            cx.notify();
        });
        let store = self.store.read(cx);
        let title = store.on_it("New network");
        let own = store.elsewhere().map(|far| far.name.as_str());
        let about_outside = format!(
            "Off, its containers reach only each other: not the internet, and not {}.",
            own.unwrap_or("this computer")
        );
        let groups = vec![
            form::field(
                "Name",
                &self.name,
                "Containers in the same network find each other by name.",
                colors,
            ),
            form::field(
                "Subnet",
                &self.subnet,
                "The addresses its containers get, such as 10.20.0.0/24.",
                colors,
            ),
            form::switch(
                "outside",
                "Reaches outside",
                about_outside,
                self.outside,
                colors,
                |toggle| toggle.on_click(outside),
            ),
        ];
        let foot = if self.creating {
            let turning = spinner(px(16.), colors.accent);
            div().h(px(32.)).flex().items_center().child(turning)
        } else {
            let create = cx.listener(|this, _: &ClickEvent, _, cx| this.create(cx));
            div().child(main_button("create", "Create Network", colors).on_click(create))
        };
        let content = Content::Groups(groups);
        let problem = self.problem.clone();
        form::frame(title.into(), problem, content, Some(foot), window, cx)
    }
}
