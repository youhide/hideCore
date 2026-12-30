//! One Linux machine up close: what uses it, where it is reached, and what was
//! chosen for it.

use std::io;

use gpui::{
    AnyElement, ClipboardItem, Context, Entity, EventEmitter, FontWeight, IntoElement,
    PromptButton, PromptLevel, Render, SharedString, Subscription, Window, div, prelude::*,
};
use hidecore_client::files::Place;
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::show::Size;
use hidecore_client::{machines, show, ssh, usb};
use hidecore_core::machine::{Choices, Machine};
use hidecore_core::paths::Paths;

use crate::choices::{Changed, ChoicesEditor, Give};
use crate::extra::Does;
use crate::files::Browser;
use crate::icons::Icon;
use crate::list::{Kind, Verb};
use crate::machines::{Machines, config, folders};
use crate::pane::{self, FILES, Pane, PaneEvent, group, pair};
use crate::snapshots::Purpose;
use crate::store::Store;
use crate::theme::Colors;
use crate::widgets::{Tone, button, icon_button, problem_bar, strip, toggle};

const TABS: [(Tab, &str); 2] = [(Tab::Overview, "Overview"), (Tab::Files, FILES)];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Overview,
    Files,
}

pub struct MachinePane {
    store: Entity<Store>,
    name: String,
    tab: Tab,
    files: Option<Entity<Browser>>,
    /// As the list last had it.
    machine: Option<Machine>,
    editor: Entity<ChoicesEditor>,
    /// Whether something was changed while it ran that counts from its next start.
    waits: bool,
    problem: Option<SharedString>,
    /// Whether the user's `ssh` knows the machines, once that was looked up.
    ssh: Option<bool>,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<PaneEvent> for MachinePane {}

impl Pane for MachinePane {
    fn new(store: Entity<Store>, id: String, cx: &mut Context<Self>) -> Self {
        let now = config(store.read(cx).snapshot());
        let editor = cx.new(|_| ChoicesEditor::new(Choices::default(), now));
        let mut pane = Self {
            _subscriptions: [
                cx.observe(&store, |this: &mut Self, _, cx| {
                    this.refresh(cx);
                    // The line may have been added from the menu.
                    if this.ssh == Some(false) {
                        this.with_ssh(ssh::Config::is_set_up, cx);
                    }
                }),
                cx.subscribe(&editor, |this, _, _: &Changed, cx| this.choose(cx)),
                cx.subscribe(&editor, |this, _, Give(id): &Give, cx| {
                    this.act(Action::GiveDevice(id.clone(), true), cx);
                }),
            ],
            store,
            name: String::new(),
            tab: Tab::Overview,
            files: None,
            machine: None,
            editor,
            waits: false,
            problem: None,
            ssh: None,
        };
        pane.show(id, cx);
        pane
    }

    fn show(&mut self, id: String, cx: &mut Context<Self>) {
        self.name = id;
        self.machine = None;
        self.files = None;
        self.select(self.tab, cx);
        self.waits = false;
        self.problem = None;
        self.refresh(cx);
        self.with_ssh(ssh::Config::is_set_up, cx);
    }

    fn look(&mut self, tab: &'static str, cx: &mut Context<Self>) {
        if let Some((tab, _)) = TABS.iter().find(|(_, title)| *title == tab) {
            self.select(*tab, cx);
        }
    }
}

impl MachinePane {
    #[cfg(test)]
    pub fn shows_files(&self) -> bool {
        self.tab == Tab::Files && self.files.is_some()
    }

    fn select(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        if tab == Tab::Files && self.files.is_none() {
            let (store, name) = (self.store.clone(), self.name.clone());
            let place = Place::Machine { name: name.clone() };
            self.files = Some(cx.new(|cx| Browser::new(store, place, name, cx)));
        }
        cx.notify();
    }

    /// Looks at the user's configuration of `ssh`, or changes it, and shows what
    /// it is then.
    fn with_ssh(
        &mut self,
        what: impl FnOnce(&ssh::Config) -> io::Result<bool> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some((paths, home)) = Paths::current().zip(std::env::home_dir()) else {
            return;
        };
        let config = ssh::Config::new(&home, &paths.data_dir);
        let done = cx.background_spawn(async move { what(&config) });
        cx.spawn(async move |this, cx| {
            let done = done.await;
            let _ = this.update(cx, |this, cx| {
                match done {
                    Ok(ssh) => this.ssh = Some(ssh),
                    Err(error) => {
                        this.problem = Some(format!("~/.ssh/config: {error}").into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Whether its programs may run commands here, and what that means.
    fn render_commands(machine: &Machine, colors: Colors, cx: &mut Context<Self>) -> gpui::Div {
        const TITLE: &str = "Commands on this computer";
        let on = machine.commands;
        let about = format!(
            "{} Off, it can still open web pages in your browser.",
            machines::COMMANDS
        );
        group("Commands", colors).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().font_weight(FontWeight::MEDIUM).child(TITLE))
                        .child(div().text_xs().text_color(colors.muted).child(about)),
                )
                .child(div().flex_none().child(
                    toggle("machine-commands", TITLE, on, colors).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.act(Action::AllowCommands(this.name.clone(), !on), cx);
                        },
                    )),
                )),
        )
    }

    /// Does it, and says what went wrong.
    fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        let done = self.store.read(cx).act(action);
        self.problem = None;
        cx.spawn(async move |this, cx| {
            if let Err(error) = done.await {
                let _ = this.update(cx, |this, cx| {
                    this.problem = Some(format!("Could not change it: {error}").into());
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    /// Offers the line for the user's configuration of `ssh`, while it is not
    /// there.
    fn render_ssh(&self, colors: Colors, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if self.ssh != Some(false) {
            return None;
        }
        let (paths, home) = Paths::current().zip(std::env::home_dir())?;
        let line = ssh::Config::new(&home, &paths.data_dir).line();
        let text = format!(
            "With one more line at the top of ~/.ssh/config, {} reaches it, and so do scp, git \
             and editors:",
            show::ssh_command(&self.name)
        );
        let add =
            button("ssh-setup", "Add the Line", colors).on_click(cx.listener(|this, _, _, cx| {
                this.with_ssh(|config| config.set_up().map(|()| true), cx);
            }));
        Some(
            group("SSH", colors)
                .child(div().text_xs().text_color(colors.muted).child(text))
                .child(pair("", line, colors))
                .child(div().flex().child(add)),
        )
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let snapshot = self.store.read(cx).snapshot().clone();
        self.editor.update(cx, |editor, cx| {
            editor.set_devices(&snapshot.usb, snapshot.engine, cx);
            editor.set_config(config(&snapshot), cx);
        });
        let mut machines = snapshot.machines.iter();
        let machine = machines.find(|machine| machine.name == self.name).cloned();
        if machine == self.machine {
            return;
        }
        if let Some(machine) = &machine {
            self.waits &= machine.running;
            let (choices, config) = (machine.choices.clone(), config(&snapshot));
            // What the user does next must not be undone by old news.
            let news = self.machine.as_ref().map(|before| &before.choices) != Some(&choices);
            if news {
                self.editor
                    .update(cx, |editor, cx| editor.set(choices, config, cx));
            }
        }
        self.machine = machine;
        cx.notify();
    }

    /// Takes what the editor has.
    fn choose(&mut self, cx: &mut Context<Self>) {
        let choices = self.editor.read(cx).choices().clone();
        let Some(machine) = &self.machine else {
            return;
        };
        let before = &machine.choices;
        let later =
            before.shares != choices.shares || before.virtual_machines != choices.virtual_machines;
        let waits = machine.running && later;
        let usb = &self.store.read(cx).snapshot().usb;
        for id in usb::to_give(usb, &before.devices, &choices.devices) {
            self.act(Action::GiveDevice(id, true), cx);
        }
        let done = self
            .store
            .read(cx)
            .act(Action::SetMachine(self.name.clone(), choices));
        self.problem = None;
        self.waits |= waits;
        cx.spawn(async move |this, cx| {
            if let Err(error) = done.await {
                let _ = this.update(cx, |this, cx| {
                    this.problem = Some(format!("Could not change it: {error}").into());
                    // As it is, not as it was wished.
                    if let Some(machine) = &this.machine {
                        let choices = machine.choices.clone();
                        let config = config(this.store.read(cx).snapshot());
                        this.editor
                            .update(cx, |editor, cx| editor.set(choices, config, cx));
                    }
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    /// The snapshots, the newest first, and the button that takes one.
    fn render_snapshots(
        &self,
        machine: &Machine,
        colors: Colors,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let edit = |id: SharedString, label: &'static str, purpose: Purpose| {
            let Does::Edit(edit) = purpose.offer(label, &machine.name).does else {
                unreachable!("it is a form");
            };
            let selector = id.to_string();
            button(id, label, colors)
                .debug_selector(move || selector)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(PaneEvent::Edit(edit.clone()))))
        };
        let about = |text: String| div().text_xs().text_color(colors.muted).child(text);
        let take = edit("take-snapshot".into(), "Take a Snapshot…", Purpose::Take);
        let folders = folders(machine, self.store.read(cx).snapshot());
        let rows = machine.snapshots.iter().rev().map(|one| {
            let name = one.name.clone();
            let id = |what: &str| SharedString::from(format!("{what}-{name}"));
            let delete = {
                let name = name.clone();
                let selector = id("delete").to_string();
                let delete = button(id("delete"), "Delete…", colors);
                delete
                    .debug_selector(move || selector)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.ask_to_forget(name.clone(), window, cx)
                    }))
            };
            let line = format!("{}, {}", show::moment(one.at), Size(one.size));
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .py_1p5()
                .border_t_1()
                .border_color(colors.border)
                .child(
                    div()
                        .child(div().font_weight(FontWeight::MEDIUM).child(name.clone()))
                        .child(about(line)),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(edit(id("back"), "Go Back…", Purpose::Back(name.clone())))
                        .child(edit(
                            id("second"),
                            "New Machine…",
                            Purpose::Second(Some(name.clone())),
                        ))
                        .child(delete),
                )
        });
        let sizes = (!machine.snapshots.is_empty()).then(|| about(machines::SIZES.to_owned()));
        group("Snapshots", colors)
            .child(about(
                "A copy of all its files, to go back to. It is on the same disk as the machine: \
                 it is no backup."
                    .to_owned(),
            ))
            .children(machines::not_in_it(&folders).map(about))
            .child(div().flex().child(take))
            .children(rows)
            .children(sizes)
    }

    fn ask_to_forget(&mut self, snapshot: String, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Delete the snapshot {snapshot} of {}?", self.name),
            Some("The machine stays as it is, and so do its other snapshots."),
            &[PromptButton::ok("Delete"), PromptButton::cancel("Cancel")],
            cx,
        );
        let action = Action::ForgetSnapshot(self.name.clone(), snapshot);
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.act(action, cx));
            }
        })
        .detach();
    }

    fn render_ports(machine: &Machine, snapshot: &Snapshot, colors: Colors) -> Option<gpui::Div> {
        if machine.ports.is_empty() {
            return None;
        }
        let ports = machine.ports.iter().map(|port| -> AnyElement {
            let text = show::machine_port(port);
            match show::machine_port_address(machine, port, snapshot) {
                Some(url) => pane::link(text, url, colors),
                None => div().child(text).into_any_element(),
            }
        });
        let taken = machine.ports.iter().any(|port| port.taken).then(|| {
            div().text_xs().text_color(colors.muted).child(
                "Something else on this computer has a port that is taken, and keeps it for as \
                 long as it runs.",
            )
        });
        Some(
            group("Listening", colors)
                .child(div().flex().flex_wrap().gap_4().children(ports))
                .children(taken),
        )
    }
}

impl Render for MachinePane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let Some(machine) = self.machine.clone() else {
            return div().size_full().into_any_element();
        };
        let sleep = config(self.store.read(cx).snapshot()).machines.sleep;
        let used = show::machine_use(&machine, sleep);
        let system = show::system(&machine);
        let (state, mood) = show::machine_state(&machine);
        // At the foot, where it moves nothing from under the pointer.
        let waits = self.waits.then(|| {
            let restart = button("restart-now", "Restart", colors)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(PaneEvent::Do(Verb::Restart))));
            strip(
                "choices-wait",
                "What you changed counts once it starts again.".to_owned(),
                Tone::News,
                vec![restart.into_any_element()],
                colors,
            )
        });
        let facts = [("System", system.clone()), ("In use by", used)];
        let facts = facts
            .into_iter()
            .filter(|(_, value)| !value.is_empty())
            .map(|(name, value)| pair(name, value, colors));
        let ssh = (self.ssh == Some(true)).then(|| {
            let command = show::ssh_command(&machine.name);
            let copy = icon_button("copy-ssh", Icon::Copy, "Copy ssh Command", colors)
                .debug_selector(|| "copy-ssh".into());
            pair("SSH", command.clone(), colors)
                .items_center()
                .child(copy.on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                }))
        });
        let snapshot = self.store.read(cx).snapshot();
        let address = show::machine_address(&machine, snapshot);
        let groups = address
            .map(|url| pane::address(url, snapshot, colors))
            .into_iter()
            .chain(Self::render_ports(&machine, snapshot, colors))
            .chain([
                div().child(self.editor.clone()).children(
                    snapshot
                        .no_windows
                        .as_ref()
                        .filter(|_| machine.choices.windows)
                        .map(|why| {
                            div()
                                .pt_2()
                                .text_xs()
                                .text_color(colors.muted)
                                .child(why.to_string())
                        }),
                ),
                self.render_snapshots(&machine, colors, cx),
                Self::render_commands(&machine, colors, cx),
                group("Machine", colors).children(facts).children(ssh),
            ])
            .chain(self.render_ssh(colors, cx))
            .collect();
        let content = match (self.tab, &self.files) {
            (Tab::Files, Some(files)) => files.clone().into_any_element(),
            _ => pane::scrolling("machine", &machine.name, groups).into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(pane::header(
                machine.name.clone(),
                Some((state.to_owned(), mood)),
                system,
                pane::Can::of(
                    self.store.read(cx),
                    Machines::NAME,
                    &machine.name,
                    Machines::verbs(&machine),
                ),
                window,
                cx,
            ))
            .children(self.problem.clone().map(|problem| {
                problem_bar(problem, colors).child(
                    icon_button("dismiss", Icon::Close, "Dismiss", colors).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.problem = None;
                            cx.notify();
                        },
                    )),
                )
            }))
            .child(pane::tabs(&TABS, self.tab, Self::select, cx))
            .child(div().flex_1().min_h_0().child(content))
            .children(waits)
            .into_any_element()
    }
}
