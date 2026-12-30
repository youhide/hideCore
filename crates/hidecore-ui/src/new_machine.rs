//! Making a Linux machine, or a whole computer: which system, its name and what it sees of this
//! computer, and then how the making goes. It goes on while something else
//! shows.

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    App, ClickEvent, Context, Div, Entity, EventEmitter, FontWeight, IntoElement, KeyDownEvent,
    PromptButton, PromptLevel, Render, Role, SharedString, Subscription, Task, Window, div,
    prelude::*, px,
};
use hidecore_client::computers::{self, HIDEOS};
use hidecore_client::live::{Make, Making};
use hidecore_client::machines;
use hidecore_client::show;
use hidecore_core::computer;
use hidecore_core::machine::{self, Choices, DISTROS, Distro, STEPS};
use hidecore_core::subids;
use hidecore_platform::Host;

use crate::choices::ChoicesEditor;
use crate::chrome;
use crate::computer::{Chooses, render_choices};
use crate::daemon;
use crate::form::{Form, FormEvent};
use crate::icons::Icon;
use crate::machines::config;
use crate::pane::{self, group};
use crate::steps::Steps;
use crate::store::Store;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::widgets::{Tone, button, icon_button, main_button, problem_bar, segmented, spinner};

pub struct NewMachine {
    store: Entity<Store>,
    distro: &'static Distro,
    release: &'static str,
    /// Whether it is to be a whole computer, with hideOS, and not one of [`DISTROS`].
    whole: bool,
    /// Whether there can be one here, once that is known, and else why not. `None` for good
    /// where hideOS is not there for computers like this.
    can_whole: Option<Result<(), String>>,
    /// What that gets.
    has: computer::Choices,
    host: Host,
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

enum New {
    Linux(machine::NewMachine),
    Whole(computer::NewComputer),
}

struct Going {
    name: String,
    /// The system it gets, such as `Ubuntu 26.04`.
    system: String,
    steps: Steps,
    _making: (Making, Task<()>),
}

impl EventEmitter<FormEvent> for NewMachine {}

impl Form for NewMachine {
    fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let distro = &DISTROS[0];
        let host = hidecore_platform::detect();
        let snapshot = store.read(cx).snapshot();
        let config = config(snapshot);
        let free = machines::free_name(distro.id, snapshot);
        let name = cx.new(|cx| TextField::new(&free, "Name of the machine", window, cx));
        let events = cx.subscribe_in(&name, window, Self::on_name);
        // It asks QEMU, on Linux.
        let can_whole = cx.background_spawn(async { computer::can_make() });
        cx.spawn(async move |this, cx| {
            let can = can_whole.await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.can_whole = can;
                cx.notify();
            });
        })
        .detach();
        Self {
            store,
            distro,
            release: distro.releases[0],
            whole: false,
            can_whole: None,
            has: computers::choices(host.cpus),
            host,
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
                going.steps.title().to_lowercase()
            );
            return Some((text, Tone::Going(going.steps.part())));
        }
        let problem = self.problem.as_ref().filter(|_| self.failed)?;
        // The rest is the end of what a package manager said.
        let first = problem.lines().next().unwrap_or_default();
        Some((first.to_owned(), Tone::Failed))
    }
}

impl Chooses for NewMachine {
    fn change(&mut self, change: impl FnOnce(&mut computer::Choices), cx: &mut Context<Self>) {
        change(&mut self.has);
        cx.notify();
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
                if self.may_make() {
                    self.make(cx);
                }
            }
            TextFieldEvent::Confirmed => {}
            TextFieldEvent::Cancelled => cx.emit(FormEvent::Close),
        }
    }

    /// Whether what is chosen can be made. What Linux is asked for is of no use to a whole
    /// computer.
    fn may_make(&self) -> bool {
        self.whole || self.allowed == Allowed::Yes
    }

    /// What there is to say of hideOS.
    fn about_whole(&self) -> Option<SharedString> {
        match &self.can_whole {
            Some(Err(why)) => Some(why.clone().into()),
            _ => self.whole.then(|| computers::WHOLE.into()),
        }
    }

    fn choose_system(&mut self, id: &'static str, cx: &mut Context<Self>) {
        self.whole = id == HIDEOS;
        if let Some(distro) = DISTROS.iter().find(|distro| distro.id == id) {
            self.distro = distro;
            self.release = distro.releases[0];
        }
        self.problem = None;
        if !self.named {
            let free = machines::free_name(id, self.store.read(cx).snapshot());
            self.name.update(cx, |name, cx| name.set_text(&free, cx));
        }
        cx.notify();
    }

    fn make(&mut self, cx: &mut Context<Self>) {
        if self.going.is_some() {
            return;
        }
        let name = self.name.read(cx).text().trim().to_owned();
        let new = if self.whole {
            computers::new(&name, self.has.clone()).map(New::Whole)
        } else {
            let asked = format!("{}:{}", self.distro.id, self.release);
            let choices = self.editor.read(cx).choices().clone();
            let home = std::env::home_dir().unwrap_or_default();
            machines::new(&name, Some(&asked), choices, &home).map(New::Linux)
        };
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
        let tell = move |news| {
            let _ = tell.unbounded_send(news);
        };
        let (making, system, steps) = match new {
            New::Linux(new) => {
                let system = format!("{} {}", self.distro.title_here(), self.release);
                (live.make_machine(new, tell), system, STEPS.to_vec())
            }
            New::Whole(new) => {
                let system = new.kept.title();
                (
                    live.make_computer(new, tell),
                    system,
                    computer::STEPS.to_vec(),
                )
            }
        };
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
            system,
            steps: Steps::new(steps),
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
            Make::Going(progress) => going.steps.hear(progress),
            Make::Starting => going.steps.begin_last(),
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

    fn render_going(&self, going: &Going, cx: &mut Context<Self>) -> Div {
        let colors = Colors::get(cx);
        let text = format!(
            "You can go on with something else meanwhile. {} starts once it is done.",
            going.name
        );
        div()
            .flex()
            .flex_col()
            .gap_5()
            .p_4()
            .child(going.steps.render(colors))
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
            .chain(matches!(self.can_whole, Some(Ok(()))).then_some((HIDEOS, "hideOS")))
            .collect();
        let choose = {
            let this = this.clone();
            move |id: &'static str, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.choose_system(id, cx));
            }
        };
        let chosen = if self.whole { HIDEOS } else { self.distro.id };
        let system = segmented("System", &distros, chosen, choose, colors);
        let release = (!self.whole && self.distro.releases.len() > 1).then(|| {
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
        let allow = (!self.may_make()).then(|| self.render_allow(cx));
        let form = [
            group("System", colors)
                .child(div().flex().child(system))
                .children(release.map(|release| div().flex().child(release)))
                .children(self.about_whole().map(|about| {
                    let text = div().text_xs().text_color(colors.muted);
                    text.child(about)
                })),
            group("Name", colors).child(self.name.clone()).child(
                div()
                    .text_xs()
                    .text_color(colors.muted)
                    .child("Also its host name: small letters, digits and dashes."),
            ),
            match self.whole {
                true => render_choices(&self.has, &self.host, cx),
                false => div().child(self.editor.clone()),
            },
        ];
        let groups = allow.into_iter().chain(form).collect();
        let make = self.may_make().then(|| {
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

        // hideOS needs none of what Linux is asked for.
        form.update(cx, |form, cx| {
            (form.allowed, form.problem) = (Allowed::No, None);
            form.choose_system(HIDEOS, cx);
        });
        cx.simulate_keystrokes("enter");
        assert!(problem(cx).starts_with("The name: "));
    }
}
