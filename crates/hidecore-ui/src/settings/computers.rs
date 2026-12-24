//! Docker on other computers (ADR 0039): the contexts over SSH that Docker has, which of
//! them the sidebar offers, and adding one.

use gpui::{
    AnyElement, ClickEvent, Context, Div, Entity, FontWeight, PromptButton, PromptLevel,
    SharedString, Subscription, Window, div, prelude::*, px,
};
use hidecore_client::context;
use hidecore_client::remote::{Address, State};

use super::{Settings, about, line};
use crate::engines;
use crate::icons::Icon;
use crate::scroll_bar;
use crate::store::Store;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::widgets::{button, icon_button, main_button, spinner, toggle};

const TITLE: &str = "Other computers";
const TEXT: &str = "Shows the Docker of a server beside this computer's: its containers, images, \
                    volumes and logs. The way there is your own SSH. Whoever may use a computer's \
                    Docker can do everything on it, so add only those that are yours to run.";

/// What is asked for one more.
pub(super) struct Adding {
    address: Entity<TextField>,
    name: Entity<TextField>,
    /// The connection that has to work first.
    trying: Option<Trying>,
    problem: Option<SharedString>,
    _events: [Subscription; 2],
}

struct Trying {
    name: String,
    address: Address,
    store: Entity<Store>,
    _news: Subscription,
}

/// `ana@server` is enough.
fn address(text: &str) -> Result<Address, SharedString> {
    let text = text.trim();
    let whole = match text.contains("://") {
        true => text.to_owned(),
        false => format!("ssh://{text}"),
    };
    Address::parse(&whole).map_err(|why| match text {
        "" => "Say where it is, such as ana@server".into(),
        _ => format!("{text} cannot be used: {why}").into(),
    })
}

/// The name as typed, or else the server's own.
fn name(typed: &str, address: &Address) -> String {
    match typed.trim() {
        "" => address.host().replace(':', "-"),
        typed => typed.to_owned(),
    }
}

impl Settings {
    pub(super) fn computers(&mut self, cx: &mut Context<Self>) -> Vec<Div> {
        // Its way to the servers is not there yet.
        if cfg!(windows) {
            return Vec::new();
        }
        let all = self.engines.read(cx).all().to_vec();
        let names = all.iter().map(|one| one.name.as_str());
        let words: Vec<_> = [TITLE, TEXT, "ssh remote server"]
            .into_iter()
            .chain(names)
            .collect();
        if !self.finds(&words) {
            return Vec::new();
        }
        let colors = Colors::get(cx);
        let add = self.adding.is_none().then(|| {
            button("add-computer", "Add…", colors).on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.ask_for_a_computer(window, cx)),
            )
        });
        let mut rows = vec![line().child(about(TEXT, colors)).children(add)];
        rows.extend(self.render_adding(cx));
        rows.extend(all.into_iter().enumerate().map(|(at, engine)| {
            let (where_it_is, can_be_used) = match &engine.address {
                Ok(_) => (engine.host.clone(), true),
                Err(why) => (format!("{}. {why}", engine.host), false),
            };
            let words = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .when(!can_be_used, |words| words.opacity(0.6))
                .child(
                    div()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(engine.name.clone()),
                )
                .child(div().text_xs().text_color(colors.muted).child(where_it_is));
            let on = engines::is_used(&engine.name, cx);
            let used = can_be_used.then(|| {
                let name = engine.name.clone();
                toggle(("use-computer", at), engine.name.clone(), on, colors)
                    .debug_selector(|| format!("use: {name}"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.engines
                            .update(cx, |engines, cx| engines.set_used(&name, !on, cx));
                    }))
            });
            let gone = engine.added.then(|| {
                let (name, label) = (engine.name.clone(), format!("Remove {}", engine.name));
                icon_button(("remove-computer", at), Icon::Trash, label, colors).on_click(
                    cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.remove_computer(name.clone(), window, cx);
                    }),
                )
            });
            let controls = div().flex().flex_none().items_center().gap_2();
            line()
                .child(words)
                .child(controls.children(gone).children(used))
        }));
        rows
    }

    fn ask_for_a_computer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut field = |label: &'static str, cx: &mut Context<Self>| {
            let field = cx.new(|cx| {
                let mut field = TextField::new("", label, window, cx);
                field.set_placeholder(label);
                field
            });
            let events = cx.subscribe(&field, |this, _, event, cx| match event {
                TextFieldEvent::Edited => {
                    if let Some(adding) = &mut this.adding {
                        adding.problem = None;
                        cx.notify();
                    }
                }
                TextFieldEvent::Cancelled => {
                    this.adding = None;
                    cx.notify();
                }
                // It comes also when the keyboard goes to the next field.
                TextFieldEvent::Confirmed => {}
            });
            (field, events)
        };
        let (address, of_address) = field("ana@server, or a host of your SSH configuration", cx);
        let (name, of_name) = field("Name, if not the server's own", cx);
        address.update(cx, |field, cx| field.focus(window, cx));
        self.adding = Some(Adding {
            address,
            name,
            trying: None,
            problem: None,
            _events: [of_address, of_name],
        });
        cx.notify();
    }

    /// Connects first: only one that works is worth a context.
    fn try_computer(&mut self, cx: &mut Context<Self>) {
        let Some(adding) = &mut self.adding else {
            return;
        };
        cx.notify();
        let address = match address(adding.address.read(cx).text()) {
            Ok(address) => address,
            Err(problem) => return adding.problem = Some(problem),
        };
        let name = name(adding.name.read(cx).text(), &address);
        let is_free = std::env::home_dir()
            .ok_or_else(|| std::io::Error::other("there is no home folder"))
            .and_then(|home| context::is_free(&context::docker_config(&home), &name));
        if let Err(error) = is_free {
            return adding.problem = Some(error.to_string().into());
        }
        let store = cx.new(|cx| Store::far(&name, address.clone(), cx));
        let news = cx.observe(&store, |this, _, cx| this.tried_computer(cx));
        adding.problem = None;
        adding.trying = Some(Trying {
            name,
            address,
            store,
            _news: news,
        });
        // It may have failed at once.
        self.tried_computer(cx);
    }

    fn tried_computer(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let trying = self.adding.as_ref().and_then(|one| one.trying.as_ref());
        let Some(trying) = trying else {
            return;
        };
        let far = trying.store.read(cx).elsewhere();
        if far.is_none_or(|far| far.connection != State::Connected) {
            return;
        }
        let (name, address) = (trying.name.clone(), trying.address.clone());
        self.adding = None;
        let engines = self.engines.clone();
        cx.spawn(async move |this, cx| {
            let of = name.clone();
            let added = cx.background_spawn(async move {
                let home = std::env::home_dir();
                let home = home.ok_or_else(|| std::io::Error::other("there is no home folder"))?;
                context::add(&context::docker_config(&home), &of, &address)
            });
            let added = added.await;
            let _ = this.update(cx, |this, cx| match added {
                Ok(()) => engines.update(cx, |engines, cx| {
                    engines.set_used(&name, true, cx);
                    engines.read(cx);
                }),
                Err(error) => {
                    this.problem = Some(format!("Could not add {name}: {error}").into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn render_adding(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let Some(adding) = &self.adding else {
            return Vec::new();
        };
        let colors = Colors::get(cx);
        let state = adding.trying.as_ref().and_then(|trying| {
            let store = trying.store.read(cx);
            Some((store.elsewhere()?.connection.clone(), trying))
        });
        let cancel = button("cancel-computer", "Cancel", colors).on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                this.adding = None;
                cx.notify();
            },
        ));
        let mut buttons: Vec<AnyElement> = vec![cancel.into_any_element()];
        let mut words = None;
        let trying = adding.trying.as_ref();
        let asked = trying.and_then(|trying| trying.store.read(cx).asked().cloned());
        let is_going = matches!(
            state,
            Some((State::Connecting | State::Asking(_) | State::Connected, _))
        );
        match state {
            Some((State::Connecting | State::Connected, _)) => {
                words = Some(("Connecting…".to_owned(), colors.muted));
            }
            // The question has its own words and buttons, below.
            Some((State::Asking(_), _)) => {}
            Some((State::Away(why), _)) => words = Some((why, colors.bad)),
            Some((State::Stuck(why), trying)) => {
                words = Some((why.to_string(), colors.bad));
                if why.is_for_a_terminal() {
                    let store = trying.store.clone();
                    let open = button("ssh-in-a-terminal", "Connect in a Terminal", colors);
                    let open =
                        open.on_click(move |_, _, cx| store.update(cx, Store::open_terminal));
                    buttons.push(open.into_any_element());
                }
            }
            None => {}
        }
        if let Some(problem) = &adding.problem {
            words = Some((problem.to_string(), colors.bad));
        }
        if !is_going {
            let add = main_button("try-computer", "Connect and Add", colors)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.try_computer(cx)));
            buttons.push(add.into_any_element());
        }
        let field = |field: &Entity<TextField>| div().flex_1().min_w_0().child(field.clone());
        let words = words.map(|(text, color)| {
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_2()
                .text_xs()
                .text_color(color)
                .children(is_going.then(|| spinner(px(14.), colors.accent)))
                .child(div().min_w_0().child(text))
        });
        let words = words.unwrap_or_else(|| div().flex_1());
        let fields = line()
            .child(field(&adding.address))
            .child(field(&adding.name));
        if let Some(asked) = asked {
            let show = scroll_bar::in_sight(&self.scroll, asked.read(cx).unseen());
            let show = line().relative().child(show);
            return vec![fields, show.child(asked)];
        }
        vec![
            fields,
            line().child(words).child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .children(buttons),
            ),
        ]
    }

    /// Back from a terminal, maybe, where `ssh` was let in.
    pub(super) fn look_at_computers(&mut self, cx: &mut Context<Self>) {
        self.engines.update(cx, |engines, cx| engines.read(cx));
        let trying = self.adding.as_ref().and_then(|one| one.trying.as_ref());
        if let Some(trying) = trying {
            trying.store.update(cx, |store, _| store.look());
        }
    }

    fn remove_computer(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Remove {name} from hideCore?"),
            Some(&format!(
                "Its Docker context goes, also for your terminals. Nothing changes on {name}."
            )),
            &[PromptButton::ok("Remove"), PromptButton::cancel("Cancel")],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let of = name.clone();
            let removed = cx.background_spawn(async move {
                let home = std::env::home_dir();
                let home = home.ok_or_else(|| std::io::Error::other("there is no home folder"))?;
                context::remove_added(&context::docker_config(&home), &of)
            });
            let removed = removed.await;
            let _ = this.update(cx, |this, cx| {
                match removed {
                    Ok(()) => this.engines.update(cx, |engines, cx| {
                        engines.set_used(&name, false, cx);
                        engines.read(cx);
                    }),
                    Err(error) => {
                        this.problem = Some(format!("Could not remove {name}: {error}").into());
                    }
                }
                // Docker's commands may go elsewhere now.
                this.look(None, cx);
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_address_is_enough() {
        let named = |text: &str, typed: &str| {
            let address = address(text).unwrap();
            (address.to_string(), name(typed, &address))
        };
        let of = |address: &str, name: &str| (address.to_owned(), name.to_owned());
        assert_eq!(named(" ana@nas ", ""), of("ssh://ana@nas", "nas"));
        assert_eq!(named("ssh://nas:22", " home "), of("ssh://nas:22", "home"));
        for wrong in ["", "tcp://nas", "-oProxyCommand=x", "ana:secret@nas"] {
            assert!(address(wrong).is_err(), "{wrong}");
        }
    }
}
