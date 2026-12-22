//! Making a Linux machine: which system, its name and what it sees of this
//! computer, and then how the making goes. It goes on while something else
//! shows.

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    App, ClickEvent, Context, Div, Entity, EventEmitter, FontWeight, IntoElement, KeyDownEvent,
    Render, Role, SharedString, Subscription, Task, Window, div, prelude::*, px,
};
use hidecore_client::live::{Make, Making};
use hidecore_client::machines;
use hidecore_client::show::Size;
use hidecore_core::machine::{Choices, DISTROS, Distro, Progress};

use crate::choices::ChoicesEditor;
use crate::chrome;
use crate::icons::Icon;
use crate::machines::config;
use crate::pane::{self, group};
use crate::store::Store;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::widgets::{button, icon_button, main_button, problem_bar, progress_bar, segmented};

pub enum NewMachineEvent {
    Close,
    /// It is there, and runs.
    Made(String),
    /// It could not be made: the form says why.
    Failed,
}

pub struct NewMachine {
    store: Entity<Store>,
    distro: &'static Distro,
    release: &'static str,
    name: Entity<TextField>,
    /// Whether the name is the user's: otherwise it follows the system.
    named: bool,
    editor: Entity<ChoicesEditor>,
    going: Option<Going>,
    problem: Option<SharedString>,
    _name: Subscription,
}

struct Going {
    name: String,
    step: SharedString,
    /// Of the step: done and all.
    bytes: Option<(u64, u64)>,
    _making: (Making, Task<()>),
}

impl EventEmitter<NewMachineEvent> for NewMachine {}

impl NewMachine {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let distro = &DISTROS[0];
        let snapshot = store.read(cx).snapshot();
        let config = config(snapshot);
        let free = machines::free_name(distro.id, &snapshot.machines);
        let name = cx.new(|cx| TextField::new(&free, "Name of the machine", window, cx));
        let events = cx.subscribe(&name, |this: &mut Self, _, event, cx| match event {
            TextFieldEvent::Edited => {
                this.named = true;
                this.problem = None;
                cx.notify();
            }
            TextFieldEvent::Confirmed => {}
            TextFieldEvent::Cancelled => cx.emit(NewMachineEvent::Close),
        });
        Self {
            store,
            distro,
            release: distro.releases[0],
            name,
            named: false,
            editor: cx.new(|_| ChoicesEditor::new(Choices::default(), config)),
            going: None,
            problem: None,
            _name: events,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |name, cx| name.focus(window, cx));
    }

    pub fn is_making(&self) -> bool {
        self.going.is_some()
    }

    fn choose_distro(&mut self, distro: &'static Distro, cx: &mut Context<Self>) {
        self.distro = distro;
        self.release = distro.releases[0];
        self.problem = None;
        if !self.named {
            let taken = &self.store.read(cx).snapshot().machines;
            let free = machines::free_name(distro.id, taken);
            self.name.update(cx, |name, cx| name.set_text(&free, cx));
        }
        cx.notify();
    }

    fn make(&mut self, cx: &mut Context<Self>) {
        if self.going.is_some() {
            return;
        }
        let name = self.name.read(cx).text().trim().to_owned();
        let asked = format!("{}:{}", self.distro.id, self.release);
        let choices = self.editor.read(cx).choices().clone();
        let home = std::env::home_dir().unwrap_or_default();
        let new = machines::new(&name, Some(&asked), choices, &home);
        let new = match new {
            Ok(new) => new,
            Err(error) => {
                self.problem = Some(format!("The name: {error}").into());
                cx.notify();
                return;
            }
        };
        let Some(live) = self.store.read(cx).live() else {
            return;
        };
        let (tell, mut told) = mpsc::unbounded();
        let making = live.make_machine(new, move |news| {
            let _ = tell.unbounded_send(news);
        });
        let follow = cx.spawn(async move |this, cx| {
            while let Some(news) = told.next().await {
                if this.update(cx, |this, cx| this.heard(news, cx)).is_err() {
                    return;
                }
            }
        });
        self.problem = None;
        self.going = Some(Going {
            name,
            step: "Beginning".into(),
            bytes: None,
            _making: (making, follow),
        });
        cx.notify();
    }

    fn heard(&mut self, news: Make, cx: &mut Context<Self>) {
        let Some(going) = &mut self.going else {
            return;
        };
        match news {
            Make::Going(Progress::Step { text }) => {
                going.step = text.into();
                going.bytes = None;
            }
            Make::Going(Progress::Bytes { done, total }) => going.bytes = Some((done, total)),
            // Said again at the end.
            Make::Going(Progress::Done | Progress::Failed { .. }) => {}
            Make::Starting => {
                going.step = "Starting it".into();
                going.bytes = None;
            }
            Make::Ended(result) => {
                let name = going.name.clone();
                self.going = None;
                match result {
                    Ok(()) => cx.emit(NewMachineEvent::Made(name)),
                    Err(error) => {
                        self.problem = Some(format!("Could not make {name}: {error}").into());
                        cx.emit(NewMachineEvent::Failed);
                    }
                }
            }
        }
        cx.notify();
    }

    fn give_up(&mut self, cx: &mut Context<Self>) {
        self.going = None;
        cx.notify();
    }

    fn render_going(&self, going: &Going, cx: &mut Context<Self>) -> Div {
        let colors = Colors::get(cx);
        let part = going
            .bytes
            .filter(|(_, total)| *total > 0)
            .map(|(done, total)| (done as f32 / total as f32).min(1.));
        let bytes = going.bytes.filter(|bytes| *bytes != (0, 0));
        let bytes = bytes.map(|(done, total)| match total {
            0 => Size(done).to_string(),
            total => format!("{} of {}", Size(done), Size(total)),
        });
        let text = format!(
            "The first time it gets the system and its programs from the internet, which takes a \
             while. It goes on if you look at something else. {} starts once it is done.",
            going.name
        );
        div()
            .flex()
            .flex_col()
            .gap_4()
            .p_4()
            .child(
                div()
                    .id("making")
                    .role(Role::Status)
                    .aria_label(going.step.clone())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .gap_3()
                            .text_sm()
                            .child(
                                div()
                                    .min_w_0()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(going.step.clone()),
                            )
                            .children(bytes.map(|bytes| {
                                div().flex_none().text_color(colors.muted).child(bytes)
                            })),
                    )
                    .children(part.map(|part| progress_bar("Downloaded", part, colors))),
            )
            .child(div().text_xs().text_color(colors.muted).child(text))
            .child(
                div().flex().child(
                    button("give-up", "Give It Up", colors)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.give_up(cx))),
                ),
            )
    }

    fn render_form(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let this = cx.weak_entity();
        let distros: Vec<_> = DISTROS
            .iter()
            .filter(|distro| distro.is_here())
            .map(|distro| (distro.id, distro.title))
            .collect();
        let choose = {
            let this = this.clone();
            move |id: &'static str, cx: &mut App| {
                let distro = DISTROS.iter().find(|distro| distro.id == id);
                if let Some(distro) = distro {
                    let _ = this.update(cx, |this, cx| this.choose_distro(distro, cx));
                }
            }
        };
        let system = segmented("System", &distros, self.distro.id, choose, colors);
        let release = (self.distro.releases.len() > 1).then(|| {
            let releases: Vec<_> = self
                .distro
                .releases
                .iter()
                .map(|one| (*one, *one))
                .collect();
            let choose = move |release: &'static str, cx: &mut App| {
                let _ = this.update(cx, |this, cx| {
                    this.release = release;
                    cx.notify();
                });
            };
            segmented("Release", &releases, self.release, choose, colors)
        });
        let groups = vec![
            group("System", colors)
                .child(div().flex().child(system))
                .children(release.map(|release| div().flex().child(release))),
            group("Name", colors).child(self.name.clone()).child(
                div()
                    .text_xs()
                    .text_color(colors.muted)
                    .child("Also its host name: small letters, digits and dashes."),
            ),
            div().child(self.editor.clone()),
        ];
        let make = main_button("make", "Create Machine", colors)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.make(cx)));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(pane::scrolling("new-machine", groups)),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .justify_end()
                    .px_4()
                    .py_2()
                    .border_t_1()
                    .border_color(colors.border)
                    .child(make),
            )
    }
}

impl Render for NewMachine {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let title = match &self.going {
            Some(going) => format!("Making {}", going.name),
            None => "New machine".to_owned(),
        };
        let content = match &self.going {
            Some(going) => self.render_going(going, cx).into_any_element(),
            None => self.render_form(cx).into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(NewMachineEvent::Close);
                    cx.stop_propagation();
                }
            }))
            .child(
                chrome::bar("new-machine-bar", colors)
                    .justify_between()
                    .gap_3()
                    .pl_4()
                    .pr(px(8. + chrome::captions_width(window)))
                    .child(
                        div()
                            .id("name")
                            .role(Role::Heading)
                            .aria_level(2)
                            .aria_label(title.clone())
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(chrome::controls().child(
                        icon_button("close", Icon::Close, "Close", colors).on_click(
                            cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(NewMachineEvent::Close)),
                        ),
                    )),
            )
            .children(
                self.problem
                    .clone()
                    .map(|problem| problem_bar(problem, colors).pr_3().py_2()),
            )
            .child(div().flex_1().min_h_0().child(content))
    }
}
