//! One more name for an image, here or in the registry it is pushed to.

use gpui::{
    ClickEvent, Context, Div, Entity, EventEmitter, IntoElement, PromptButton, PromptLevel, Render,
    SharedString, Subscription, Window, div, prelude::*, px,
};
use hidecore_client::docker::Engine;
use hidecore_client::images::{self, Name};
use hidecore_client::model::Image;
use hidecore_client::show;

use super::{Images, whole_name};
use crate::form::{self, Content, FormEvent};
use crate::list::Kind;
use crate::pane::{group, now};
use crate::shown;
use crate::store::Store;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::widgets::{main_button, spinner};
use crate::work::Job;

/// What the name is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum For {
    Tag,
    Push,
}

pub struct NameForm {
    store: Entity<Store>,
    what: For,
    id: String,
    /// What the image is called now.
    shown: String,
    name: Entity<TextField>,
    /// Docker is asked for it now.
    going: bool,
    problem: Option<SharedString>,
    _name: Subscription,
}

impl EventEmitter<FormEvent> for NameForm {}

impl NameForm {
    pub fn new(
        store: Entity<Store>,
        image: &Image,
        what: For,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // One that says where it goes is the likeliest to be pushed.
        let away = image.tags.iter().find(|tag| tag.contains('/'));
        let text = away.or(image.tags.first()).filter(|_| what == For::Push);
        let text = text.cloned().unwrap_or_default();
        let hint = match what {
            For::Tag => "Such as shop:2",
            For::Push => "Such as ana/shop:1 or ghcr.io/ana/shop:1",
        };
        let name = cx.new(|cx| TextField::new(&text, hint, window, cx));
        name.update(cx, |name, cx| name.focus(window, cx));
        Self {
            _name: shown::subscribe(&name, cx, Self::heard),
            store,
            what,
            id: image.id.clone(),
            shown: whole_name(image).to_owned(),
            name,
            going: false,
            problem: None,
        }
    }

    /// The registry that the name in the field is of.
    #[cfg(test)]
    pub fn goes(&self, cx: &gpui::App) -> String {
        self.asked(cx).unwrap().registry().to_owned()
    }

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
                self.go_on(window, cx);
            }
            TextFieldEvent::Confirmed => {}
            TextFieldEvent::Cancelled => cx.emit(FormEvent::Close),
        }
    }

    /// The name in the field, if it can be given.
    fn asked(&self, cx: &gpui::App) -> Result<Name, String> {
        let name = Name::parse(self.name.read(cx).text())?;
        if name.is_fixed() {
            return Err("What comes after an @ is made of the image itself: leave it out.".into());
        }
        if self.what == For::Push && name.is_official() {
            return Err(format!(
                "Docker Hub wants your user name before it, as in ana/{name}."
            ));
        }
        Ok(name)
    }

    /// The image that has the name here, and whether it is this one.
    fn holder<'a>(&self, name: &Name, cx: &'a gpui::App) -> Option<(&'a Image, bool)> {
        let image = name.holder(&self.store.read(cx).snapshot().images)?;
        Some((image, image.id == self.id))
    }

    pub(super) fn go_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.going {
            return;
        }
        let asked = self
            .asked(cx)
            .and_then(|name| match self.holder(&name, cx) {
                Some((_, true)) if self.what == For::Tag => {
                    Err(format!("It has the name {name} already."))
                }
                Some((image, false)) => {
                    let made = show::ago(image.created, now());
                    Ok((name, Some(made)))
                }
                _ => Ok((name, None)),
            });
        let (name, taken) = match asked {
            Ok(asked) => asked,
            Err(problem) => {
                self.problem = Some(problem.into());
                return cx.notify();
            }
        };
        let Some(made) = taken else {
            return self.go(name, cx);
        };
        let go = match self.what {
            For::Tag => "Take Name",
            For::Push => "Take Name and Push",
        };
        let store = self.store.read(cx);
        let question = store.on_it(&format!("Take the name {name} from another image?"));
        let go = store.on_it(go);
        let answer = window.prompt(
            PromptLevel::Warning,
            &question,
            Some(&format!(
                "The image that has it was made {made}. It stays, without this name."
            )),
            &[PromptButton::ok(go), PromptButton::cancel("Cancel")],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.go(name, cx));
            }
        })
        .detach();
    }

    fn go(&mut self, name: Name, cx: &mut Context<Self>) {
        let id = self.id.clone();
        if self.what == For::Push {
            let job = Job::new(
                format!("Pushing {name}"),
                format!("push {name}"),
                move |sockets, worker| {
                    let engine = Engine::connect(&sockets.docker)?;
                    images::push(&engine, &sockets.docker, &id, &name, worker)
                },
            );
            let work = self
                .store
                .update(cx, |store, cx| store.begin(Images::NAME, job, cx));
            return cx.emit(FormEvent::Began(work));
        }
        let named = self
            .store
            .read(cx)
            .docker(move |engine| images::tag(engine, &id, &name));
        (self.going, self.problem) = (true, None);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let named = named.await;
            let _ = this.update(cx, |this, cx| {
                this.going = false;
                match named {
                    Ok(()) => cx.emit(FormEvent::Made(this.id.clone())),
                    Err(error) => {
                        this.problem = Some(format!("Could not name it: {error}").into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// What comes of the name as it is in the field now.
    fn render_what_follows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let colors = Colors::get(cx);
        let Ok(name) = self.asked(cx) else {
            return Vec::new();
        };
        let line = |text: String| div().text_sm().child(text);
        let word = |text: SharedString| div().text_xs().text_color(colors.muted).child(text);
        // As with a Docker context: the engine that pushes is given it.
        let login = match self.store.read(cx).elsewhere() {
            Some(far) => format!(
                "The login for that registry that Docker has on this computer is given to the \
                 Docker on {}.",
                far.name
            ),
            None => "Docker's login for that registry is used.".to_owned(),
        };
        let goes = (self.what == For::Push).then(|| {
            group("Where it goes", colors)
                .child(line(format!("To {}, as {name}.", name.registry())))
                .child(word(
                    "Whoever may read it there can get it: everybody, if it is public. It takes \
                     the place of what has this name there."
                        .into(),
                ))
                .child(word(login.into()))
        });
        let holder = self.holder(&name, cx).map(|(_, own)| own);
        let here = match (holder, self.what) {
            (Some(false), _) => Some(format!(
                "{name} is the name of another image, which loses it."
            )),
            (None, For::Push) => Some(format!("{} gets this name here too.", self.shown)),
            _ => None,
        };
        let here = here.map(|text| group("Here", colors).child(line(text)));
        goes.into_iter().chain(here).collect()
    }
}

impl Render for NameForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let (title, about, go) = match self.what {
            For::Tag => (
                format!("Another name for {}", self.shown),
                "It keeps those that it has. Without a tag, as in :2, it is :latest.",
                "Add Name",
            ),
            For::Push => (
                format!("Push {}", self.shown),
                "It says where it goes. Without a registry before it, that is Docker Hub.",
                "Push",
            ),
        };
        let mut groups = vec![form::field("Name", &self.name, about, colors)];
        groups.extend(self.render_what_follows(cx));
        let foot = if self.going {
            let turning = spinner(px(16.), colors.accent);
            div().h(px(32.)).flex().items_center().child(turning)
        } else {
            let go_on = cx.listener(|this, _: &ClickEvent, window, cx| this.go_on(window, cx));
            div().child(main_button("name-it", go, colors).on_click(go_on))
        };
        form::frame(
            self.store.read(cx).on_it(&title).into(),
            self.problem.clone(),
            Content::Groups(groups),
            Some(foot),
            window,
            cx,
        )
    }
}
