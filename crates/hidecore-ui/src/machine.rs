//! One Linux machine up close: what uses it, where it is reached, and what was
//! chosen for it.

use gpui::{
    AnyElement, Context, Entity, EventEmitter, IntoElement, Render, SharedString, Subscription,
    Window, div, prelude::*,
};
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::show;
use hidecore_core::machine::{Choices, Machine};

use crate::choices::{Changed, ChoicesEditor};
use crate::icons::Icon;
use crate::list::{Kind, Verb};
use crate::machines::{Machines, config};
use crate::pane::{self, Pane, PaneEvent, group, pair};
use crate::store::Store;
use crate::theme::Colors;
use crate::widgets::{button, icon_button, problem_bar, strip};

pub struct MachinePane {
    store: Entity<Store>,
    name: String,
    /// As the list last had it.
    machine: Option<Machine>,
    editor: Entity<ChoicesEditor>,
    /// Whether its folders were changed while it ran.
    waits: bool,
    problem: Option<SharedString>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<PaneEvent> for MachinePane {}

impl Pane for MachinePane {
    fn new(store: Entity<Store>, id: String, cx: &mut Context<Self>) -> Self {
        let now = config(store.read(cx).snapshot());
        let editor = cx.new(|_| ChoicesEditor::new(Choices::default(), now));
        let mut pane = Self {
            _subscriptions: [
                cx.observe(&store, |this: &mut Self, _, cx| this.refresh(cx)),
                cx.subscribe(&editor, |this, _, _: &Changed, cx| this.choose(cx)),
            ],
            store,
            name: String::new(),
            machine: None,
            editor,
            waits: false,
            problem: None,
        };
        pane.show(id, cx);
        pane
    }

    fn show(&mut self, id: String, cx: &mut Context<Self>) {
        self.name = id;
        self.machine = None;
        self.waits = false;
        self.problem = None;
        self.refresh(cx);
    }
}

impl MachinePane {
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let snapshot = self.store.read(cx).snapshot();
        let mut machines = snapshot.machines.iter();
        let machine = machines.find(|machine| machine.name == self.name).cloned();
        if machine == self.machine {
            return;
        }
        if let Some(machine) = &machine {
            self.waits &= machine.running;
            let (choices, config) = (machine.choices.clone(), config(snapshot));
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
        let folders = machine.running && machine.choices.shares != choices.shares;
        let done = self
            .store
            .read(cx)
            .act(Action::SetMachine(self.name.clone(), choices));
        self.problem = None;
        self.waits |= folders;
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
                "folders-wait",
                "It has its folders as they were until it starts again.".to_owned(),
                false,
                vec![restart.into_any_element()],
                colors,
            )
        });
        let facts = [
            ("System", system.clone()),
            ("In use by", used),
            ("Shell", format!("hidecore shell {}", machine.name)),
        ];
        let facts = facts
            .into_iter()
            .filter(|(_, value)| !value.is_empty())
            .map(|(name, value)| pair(name, value, colors));
        let snapshot = self.store.read(cx).snapshot();
        let address = show::machine_address(&machine, snapshot);
        let groups = address
            .map(|url| pane::address(url, colors))
            .into_iter()
            .chain(Self::render_ports(&machine, snapshot, colors))
            .chain([
                div().child(self.editor.clone()),
                group("Machine", colors).children(facts),
            ])
            .collect();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(pane::header(
                machine.name.clone(),
                Some((state.to_owned(), mood)),
                system,
                Machines::verbs(&machine),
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
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(pane::scrolling("machine", groups)),
            )
            .children(waits)
            .into_any_element()
    }
}
