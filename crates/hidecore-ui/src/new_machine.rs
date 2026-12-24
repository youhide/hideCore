//! Making a Linux machine: which system, its name and what it sees of this
//! computer, and then how the making goes. It goes on while something else
//! shows.

use std::cmp::Ordering;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    App, ClickEvent, Context, Div, Entity, EventEmitter, FontWeight, IntoElement, KeyDownEvent,
    PromptButton, PromptLevel, Render, Role, SharedString, Subscription, Task, Window, div,
    prelude::*, px,
};
use hidecore_client::live::{Make, Making};
use hidecore_client::machines;
use hidecore_client::show::{self, Mood, Size};
use hidecore_core::machine::{Choices, DISTROS, Distro, Progress, STEPS};
use hidecore_core::subids;

use crate::choices::ChoicesEditor;
use crate::chrome;
use crate::daemon;
use crate::form::{Form, FormEvent};
use crate::icons::{Icon, icon};
use crate::machines::config;
use crate::pane::{self, group};
use crate::store::Store;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::widgets::{
    Tone, button, dot, icon_button, main_button, problem_bar, progress_bar, segmented, spinner,
};

pub struct NewMachine {
    store: Entity<Store>,
    distro: &'static Distro,
    release: &'static str,
    name: Entity<TextField>,
    /// Whether the name is the user's: otherwise it follows the system.
    named: bool,
    editor: Entity<ChoicesEditor>,
    going: Option<Going>,
    allowed: Allowed,
    problem: Option<SharedString>,
    /// Whether that is why the last one could not be made.
    failed: bool,
    _name: Subscription,
}

/// Whether this computer lets hideCore make machines, which on Linux it is asked
/// for once.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Allowed {
    No,
    Asking,
    Yes,
}

struct Going {
    name: String,
    /// The system it gets, such as `Ubuntu 26.04`.
    system: String,
    /// Which of [`STEPS`] is under way, and since when.
    step: usize,
    since: Instant,
    /// How long each one before took.
    took: Vec<Duration>,
    /// What the step is at, and how much of it is done.
    at: Option<At>,
    _making: (Making, Task<()>),
}

enum At {
    Bytes {
        done: u64,
        total: u64,
    },
    Doing {
        text: SharedString,
        done: u64,
        total: u64,
    },
}

impl At {
    /// From 0 to 1, where it is known. What came whole is not all: it has to be put in
    /// its place.
    fn part(&self) -> Option<f32> {
        let (&Self::Bytes { done, total } | &Self::Doing { done, total, .. }) = self;
        (done < total).then_some(done as f32 / total as f32)
    }
}

impl Going {
    fn begin(&mut self, step: usize) {
        if step > self.step {
            // One that was not told of took no time.
            self.took.push(self.since.elapsed());
            self.took.resize(step, Duration::ZERO);
            self.since = Instant::now();
        }
        self.step = step;
        self.at = None;
    }

    fn part(&self) -> Option<f32> {
        self.at.as_ref().and_then(At::part)
    }
}

impl EventEmitter<FormEvent> for NewMachine {}

impl Form for NewMachine {
    fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let distro = &DISTROS[0];
        let snapshot = store.read(cx).snapshot();
        let config = config(snapshot);
        let free = machines::free_name(distro.id, &snapshot.machines);
        let name = cx.new(|cx| TextField::new(&free, "Name of the machine", window, cx));
        let events = cx.subscribe_in(&name, window, Self::on_name);
        Self {
            store,
            distro,
            release: distro.releases[0],
            name,
            named: false,
            editor: cx.new(|_| ChoicesEditor::new(Choices::of_a_new_one(), config)),
            going: None,
            allowed: if daemon::machines_are_allowed() {
                Allowed::Yes
            } else {
                Allowed::No
            },
            problem: None,
            failed: false,
            _name: events,
        }
    }

    fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |name, cx| name.focus(window, cx));
    }

    fn making(&self) -> Option<SharedString> {
        self.going.as_ref().map(|going| going.name.clone().into())
    }

    fn line(&self) -> Option<(String, Tone)> {
        if let Some(going) = &self.going {
            let text = format!(
                "Creating {}: {}",
                going.name,
                STEPS[going.step].to_lowercase()
            );
            return Some((text, Tone::Going(going.part())));
        }
        let problem = self.problem.as_ref().filter(|_| self.failed)?;
        // The rest is the end of what a package manager said.
        let first = problem.lines().next().unwrap_or_default();
        Some((first.to_owned(), Tone::Failed))
    }
}

impl NewMachine {
    fn on_name(
        &mut self,
        name: &Entity<TextField>,
        event: &TextFieldEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextFieldEvent::Edited => {
                self.named = true;
                self.problem = None;
                cx.notify();
            }
            // Enter does what the button does, where there is one. Leaving the field
            // confirms too, and does nothing.
            TextFieldEvent::Confirmed if name.read(cx).has_keyboard(window) => {
                if self.allowed == Allowed::Yes {
                    self.make(cx);
                }
            }
            TextFieldEvent::Confirmed => {}
            TextFieldEvent::Cancelled => cx.emit(FormEvent::Close),
        }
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
        (self.problem, self.failed) = (None, false);
        self.going = Some(Going {
            name,
            system: format!("{} {}", self.distro.title_here(), self.release),
            step: 0,
            since: Instant::now(),
            took: Vec::new(),
            at: None,
            _making: (making, follow),
        });
        cx.notify();
    }

    fn ask_to_allow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stops) = show::what_stops(self.store.read(cx).snapshot()) else {
            self.allow(cx);
            return;
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            "Allow machines and restart hideCore now?",
            Some(&format!(
                "This stops {stops}. Docker starts again the containers with a restart policy. \
                 Nothing in hideCore is deleted."
            )),
            &[
                PromptButton::ok("Allow Machines"),
                PromptButton::cancel("Later"),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, Self::allow);
            }
        })
        .detach();
    }

    fn allow(&mut self, cx: &mut Context<Self>) {
        if self.allowed != Allowed::No {
            return;
        }
        self.allowed = Allowed::Asking;
        self.problem = None;
        let asked = cx.background_spawn(async { daemon::allow_machines() });
        cx.spawn(async move |this, cx| {
            let answer = asked.await;
            let _ = this.update(cx, |this, cx| {
                match answer {
                    Ok(()) => this.allowed = Allowed::Yes,
                    Err(error) => {
                        this.allowed = Allowed::No;
                        this.problem = Some(error.to_string().into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn render_allow(&self, cx: &mut Context<Self>) -> Div {
        let colors = Colors::get(cx);
        let control = if self.allowed == Allowed::Asking {
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .child(spinner(px(16.), colors.accent))
                .child("Waiting for your password, then for the engine")
        } else {
            let ask = cx.listener(|this, _: &ClickEvent, window, cx| this.ask_to_allow(window, cx));
            div()
                .flex()
                .child(button("allow", "Allow Machines", colors).on_click(ask))
        };
        group("Before the first machine", colors)
            .child(
                div()
                    .text_xs()
                    .text_color(colors.muted)
                    .child(machines::ALLOW),
            )
            .child(control)
    }

    fn heard(&mut self, news: Make, cx: &mut Context<Self>) {
        let Some(going) = &mut self.going else {
            return;
        };
        match news {
            Make::Going(Progress::Step { text }) => {
                if let Some(step) = STEPS.iter().position(|step| *step == text) {
                    going.begin(step);
                }
            }
            Make::Going(Progress::Bytes { done, total }) => {
                going.at = Some(At::Bytes { done, total });
            }
            Make::Going(Progress::Doing { text, done, total }) => {
                let text = text.into();
                going.at = Some(At::Doing { text, done, total });
            }
            // Said again at the end.
            Make::Going(Progress::Done | Progress::Failed { .. }) => {}
            Make::Starting => going.begin(STEPS.len() - 1),
            Make::Ended(result) => {
                let name = going.name.clone();
                self.going = None;
                match result {
                    Ok(()) => cx.emit(FormEvent::Made(name)),
                    Err(error) => {
                        // The engine may run since before they were set aside.
                        if error.to_string() == subids::MISSING {
                            self.allowed = Allowed::No;
                        }
                        self.problem = Some(format!("Could not create {name}: {error}").into());
                        self.failed = true;
                        cx.emit(FormEvent::Failed);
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

    /// Every step, for the user to see where it is, and what the one under way is at.
    fn render_going(&self, going: &Going, cx: &mut Context<Self>) -> Div {
        let colors = Colors::get(cx);
        let steps = STEPS.iter().enumerate().map(|(index, title)| {
            let mark = match index.cmp(&going.step) {
                Ordering::Less => icon(Icon::Check, px(14.), colors.good).into_any_element(),
                Ordering::Equal => spinner(px(16.), colors.accent).into_any_element(),
                Ordering::Greater => dot(Mood::Quiet, colors).into_any_element(),
            };
            let passed = show::took_whole(going.since.elapsed().as_secs());
            let (said, state) = match (index.cmp(&going.step), &going.at) {
                (Ordering::Less, _) => {
                    // Not the ones that nothing was heard of.
                    let took = Some(going.took[index]).filter(|took| !took.is_zero());
                    let took = took.map(|took| show::took_whole(took.as_secs().max(1)));
                    (took.unwrap_or_default(), "done")
                }
                (Ordering::Greater, _) => (String::new(), "to come"),
                (Ordering::Equal, Some(At::Bytes { done, total })) if *total > 0 => {
                    (format!("{} of {}", Size(*done), Size(*total)), "now")
                }
                (Ordering::Equal, Some(At::Doing { done, total, .. })) if done < total => {
                    (format!("{}%", done * 100 / total), "now")
                }
                (Ordering::Equal, _) => (passed, "now"),
            };
            let now = index == going.step;
            let under = now.then(|| {
                let detail = match &going.at {
                    Some(At::Doing { text, .. }) => text.clone(),
                    _ => SharedString::default(),
                };
                div()
                    .pl(px(28.))
                    .child(progress_bar(title, going.part(), colors))
                    // It has its place before there is something in it.
                    .child(
                        div()
                            .h(px(26.))
                            .pt_2()
                            .text_xs()
                            .text_color(colors.muted)
                            .truncate()
                            .child(detail),
                    )
            });
            div()
                .id(*title)
                .role(Role::ListItem)
                .aria_label(format!("{title}, {state}"))
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .text_sm()
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(16.))
                                .child(mark),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .when(now, |title| title.font_weight(FontWeight::MEDIUM))
                                .when(!now, |title| title.text_color(colors.muted))
                                .child(*title),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(colors.muted)
                                .child(said),
                        ),
                )
                .children(under)
        });
        let text = format!(
            "You can go on with something else meanwhile. {} starts once it is done.",
            going.name
        );
        div()
            .flex()
            .flex_col()
            .gap_5()
            .p_4()
            .child(
                div()
                    .id("making")
                    .role(Role::List)
                    .aria_label("Steps")
                    .flex()
                    .flex_col()
                    .gap_4()
                    .children(steps),
            )
            .child(div().text_xs().text_color(colors.muted).child(text))
            .child(
                div().flex().child(
                    button("give-up", "Cancel", colors)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.give_up(cx))),
                ),
            )
    }

    fn render_form(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let this = cx.weak_entity();
        let distros: Vec<_> = DISTROS
            .iter()
            .map(|distro| (distro.id, distro.title_here()))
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
        let allow = (self.allowed != Allowed::Yes).then(|| self.render_allow(cx));
        let form = [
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
        let groups = allow.into_iter().chain(form).collect();
        let make = (self.allowed == Allowed::Yes).then(|| {
            main_button("make", "Create Machine", colors)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.make(cx)))
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(pane::scrolling("new-machine", "", groups)),
            )
            .children(make.map(|make| {
                div()
                    .flex()
                    .flex_none()
                    .justify_end()
                    .px_4()
                    .py_2()
                    .border_t_1()
                    .border_color(colors.border)
                    .child(make)
            }))
    }
}

impl Render for NewMachine {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let title = match &self.going {
            Some(going) => format!("Creating {}", going.name),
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
                    cx.emit(FormEvent::Close);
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
                            .flex()
                            .gap_2()
                            .min_w_0()
                            .text_sm()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .children(self.going.as_ref().map(|going| {
                                div()
                                    .flex_none()
                                    .text_color(colors.muted)
                                    .child(going.system.clone())
                            })),
                    )
                    .child(chrome::controls().child(
                        icon_button("close", Icon::Close, "Close", colors).on_click(
                            cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(FormEvent::Close)),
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

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext, WindowAppearance};

    use super::*;
    use crate::shown;

    #[gpui::test]
    fn enter_in_the_name_does_what_the_button_does(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Colors::of(WindowAppearance::Dark));
            crate::text_field::bind_keys(cx);
        });
        let store = cx.new(|cx| Store::for_a_test(Default::default(), cx));
        let (form, cx) = cx.add_window_view(|window, cx| {
            shown::set(window, cx);
            let form = NewMachine::new(store, window, cx);
            form.focus(window, cx);
            form
        });
        let problem = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            let problem = form.read_with(cx, |form, _| form.problem.clone());
            problem.unwrap_or_default()
        };
        let allow = |allowed, cx: &mut VisualTestContext| {
            form.update(cx, |form, _| form.allowed = allowed);
        };
        // There is no button yet.
        allow(Allowed::No, cx);
        cx.simulate_input("no name");
        cx.simulate_keystrokes("enter");
        assert_eq!(problem(cx), "");
        allow(Allowed::Yes, cx);
        cx.simulate_input("!");
        // The keyboard went elsewhere.
        cx.update(|window, cx| window.blur(cx));
        assert_eq!(problem(cx), "");
        cx.update(|window, cx| form.update(cx, |form, cx| form.focus(window, cx)));
        cx.simulate_keystrokes("enter");
        assert!(problem(cx).starts_with("The name: "));
        form.read_with(cx, |form, _| assert!(form.going.is_none()));
    }
}
