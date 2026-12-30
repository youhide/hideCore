//! What is asked before a machine's files are copied (ADR 0037): for a snapshot, before going
//! back to one, and for a second machine.

use std::io;

use gpui::{
    ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, IntoElement, KeyDownEvent, Render,
    SharedString, Subscription, Window, div, prelude::*,
};
use hidecore_client::control::Client;
use hidecore_client::machines;
use hidecore_client::show::{self, Size};
use hidecore_core::machine::{Machine, MachineJob, Measured, check_name, check_snapshot_name};

use crate::extra::Offer;
use crate::form::{self, Content, FormEvent};
use crate::list::Kind;
use crate::machines::{Machines, folders};
use crate::pane::group;
use crate::shown;
use crate::store::Store;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::widgets::{danger_button, main_button};
use crate::work::Job;

/// What the files are copied for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Purpose {
    Take,
    /// To the snapshot of this name.
    Back(String),
    /// A second machine, of a snapshot or of the machine as it is.
    Second(Option<String>),
}

impl Purpose {
    /// Opens the form for it, about the machine of this name.
    pub fn offer(self, label: &'static str, machine: &str) -> Offer {
        let machine = machine.to_owned();
        Offer::edit(label, move |store, window, cx| {
            SnapshotForm::new(self.clone(), machine.clone(), store, window, cx)
        })
    }
}

/// How much a copy takes, where the disk cannot have the same blocks in two files.
enum Room {
    /// It can: a copy takes next to nothing.
    Unneeded,
    Looking,
    Is(Measured),
    /// The engine looks again before it copies, and says what is wrong.
    Unknown,
}

pub struct SnapshotForm {
    store: Entity<Store>,
    machine: String,
    purpose: Purpose,
    /// Of the snapshot, or of the second machine.
    name: Entity<TextField>,
    /// Whether what it is now is kept when it goes back.
    keep: bool,
    room: Room,
    problem: Option<SharedString>,
    /// Has the keyboard where there is no name to type.
    keys: FocusHandle,
    _heard: [Subscription; 2],
}

impl EventEmitter<FormEvent> for SnapshotForm {}

impl SnapshotForm {
    /// It has the keyboard.
    pub fn new(
        purpose: Purpose,
        machine: String,
        store: Entity<Store>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let snapshot = store.read(cx).snapshot();
        let found = snapshot.machines.iter().find(|one| one.name == machine);
        let clones = found.is_some_and(|one| one.clones);
        let (free, about) = match &purpose {
            Purpose::Second(_) => (
                machines::free_name(&machine, snapshot),
                "Name of the machine",
            ),
            _ => (
                machines::snapshot_name(found.map_or(&[], |one| &one.snapshots)),
                "Name of the snapshot",
            ),
        };
        let name = cx.new(|cx| TextField::new("", about, window, cx));
        name.update(cx, |name, cx| name.set_text(&free, cx));
        let mut form = Self {
            _heard: [
                shown::subscribe(&name, cx, Self::heard),
                // It may be started or stopped while this is open.
                cx.observe(&store, |_, _, cx| cx.notify()),
            ],
            store,
            machine,
            purpose,
            name,
            keep: clones,
            room: Room::Unneeded,
            problem: None,
            keys: cx.focus_handle(),
        };
        if !clones {
            form.measure(cx);
        }
        match form.purpose {
            Purpose::Back(_) => window.focus(&form.keys, cx),
            _ => form.name.update(cx, |name, cx| name.focus(window, cx)),
        }
        form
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
            TextFieldEvent::Confirmed if field.read(cx).has_keyboard(window) => self.go(cx),
            TextFieldEvent::Confirmed => {}
            TextFieldEvent::Cancelled => cx.emit(FormEvent::Close),
        }
    }

    /// The machine as the list has it now.
    fn machine<'a>(&self, cx: &'a Context<Self>) -> Option<&'a Machine> {
        let mut all = self.store.read(cx).snapshot().machines.iter();
        all.find(|one| one.name == self.machine)
    }

    /// Asks the engine what a copy takes, and what there is.
    fn measure(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let Some(control) = store.live().map(|live| live.sockets().control.clone()) else {
            self.room = Room::Unknown;
            return;
        };
        self.room = Room::Looking;
        let name = self.machine.clone();
        let asked = cx.background_spawn(async move {
            let client = Client::connect(&control)?;
            let mut client = client.ok_or_else(|| io::Error::other("hideCore is not running"))?;
            machines::measure(&mut client, &name)
        });
        cx.spawn(async move |this, cx| {
            let answer = asked.await;
            let _ = this.update(cx, |this, cx| {
                this.room = answer.map_or(Room::Unknown, Room::Is);
                cx.notify();
            });
        })
        .detach();
    }

    /// What the copy takes, and what there is for it, once that is known.
    fn takes(&self, machine: &Machine) -> Option<(u64, u64)> {
        let Room::Is(measured) = &self.room else {
            return None;
        };
        let size = |of: &str| {
            let found = machine.snapshots.iter().find(|one| one.name == of);
            found.map(|one| one.size)
        };
        Some(match &self.purpose {
            Purpose::Back(to) => (size(to)?, measured.room),
            Purpose::Second(Some(from)) => machines::from_a_snapshot(measured, size(from)?),
            Purpose::Take | Purpose::Second(None) => machines::as_it_is(measured),
        })
    }

    fn say(&mut self, problem: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.problem = Some(problem.into());
        cx.notify();
    }

    fn go(&mut self, cx: &mut Context<Self>) {
        let name = self.name.read(cx).text().trim().to_owned();
        let Some(machine) = self.machine(cx).cloned() else {
            return self.say(format!("There is no machine called {}.", self.machine), cx);
        };
        let snapshots = &machine.snapshots;
        let there = |name: &str| snapshots.iter().any(|one| one.name == name);
        let wrong = match &self.purpose {
            Purpose::Take => check_snapshot_name(&name).err().or_else(|| {
                there(&name).then(|| format!("{} has a snapshot called {name}", machine.name))
            }),
            Purpose::Second(_) => check_name(&name).err().or_else(|| {
                let mut all = self.store.read(cx).snapshot().machines.iter();
                all.any(|one| one.name == name)
                    .then(|| format!("there is a machine called {name}"))
            }),
            Purpose::Back(_) => None,
        };
        if let Some(wrong) = wrong {
            return self.say(format!("The name: {wrong}."), cx);
        }
        if let Purpose::Back(from) | Purpose::Second(Some(from)) = &self.purpose
            && !there(from)
        {
            return self.say(format!("The snapshot {from} is not there any more."), cx);
        }
        if let Some((size, room)) = self.takes(&machine)
            && size > room
        {
            return self.say("There is too little room on the disk.", cx);
        }
        let job = self.job(&machine, name);
        let work = self
            .store
            .update(cx, |store, cx| store.begin(Machines::NAME, job, cx));
        cx.emit(FormEvent::Began(work));
    }

    /// What the engine is asked for. `new` is the name of what comes of it.
    fn asked(&self, machine: &Machine, new: String) -> MachineJob {
        let name = machine.name.clone();
        // It was said that it is shut down for it.
        let stop = !machine.clones;
        match &self.purpose {
            Purpose::Take => MachineJob::Snapshot {
                name,
                snapshot: new,
                stop,
            },
            Purpose::Back(to) => MachineJob::Back {
                name,
                snapshot: to.clone(),
                keep: self.keep.then_some(new),
            },
            Purpose::Second(from) => MachineJob::Copy {
                name,
                from: from.clone(),
                to: new,
                stop,
            },
        }
    }

    fn job(&self, machine: &Machine, new: String) -> Job {
        let name = &machine.name;
        let (doing, what, done) = match &self.purpose {
            Purpose::Take => (
                format!("Taking a snapshot of {name}"),
                format!("take a snapshot of {name}"),
                [Some(format!("{name} has the snapshot {new}.")), None],
            ),
            Purpose::Back(to) => (
                format!("Going back to {to}"),
                format!("take {name} back to {to}"),
                [
                    Some(format!("{name} is as it was in {to}.")),
                    self.keep
                        .then(|| format!("As {name} was until now, it is in the snapshot {new}.")),
                ],
            ),
            Purpose::Second(_) => (
                format!("Making {new}"),
                format!("make {new}"),
                [Some(format!("{new} is there, and off.")), None],
            ),
        };
        let job = self.asked(machine, new);
        Job::new(doing, what, move |sockets, worker| {
            machines::at_work(&sockets.control, job, worker)?;
            done.into_iter().flatten().for_each(|line| worker.say(line));
            Ok(())
        })
    }

    /// What it means for the machine and for the disk.
    fn render_meanwhile(&self, machine: &Machine, colors: Colors) -> Option<Div> {
        let of_a_snapshot = matches!(self.purpose, Purpose::Back(_) | Purpose::Second(Some(_)));
        let stands = match &self.purpose {
            Purpose::Back(_) if machine.running => Some(
                "It runs until the copy is there. Then it is shut down and started again: what \
                 runs in it now ends.",
            ),
            _ if of_a_snapshot || !machine.running => None,
            _ if machine.clones => Some(machines::AS_IF_THE_POWER_HAD_GONE),
            _ => Some(machines::HAS_TO_BE_OFF),
        };
        let room = match (&self.room, self.takes(machine)) {
            (Room::Looking, _) => Some("Looking at how much there is to copy.".to_owned()),
            (Room::Is(measured), Some((size, room))) if !of_a_snapshot && size <= room => {
                Some(machines::takes(measured))
            }
            (_, Some((size, room))) => Some(if size > room {
                format!(
                    "A copy of its files takes {}, and the disk has only {} for it.",
                    Size(size),
                    Size(room)
                )
            } else {
                format!(
                    "A copy of its files takes {}. The disk has {} for it.",
                    Size(size),
                    Size(room)
                )
            }),
            _ => None,
        };
        if stands.is_none() && room.is_none() {
            return None;
        }
        Some(
            group("Meanwhile", colors)
                .children(stands.map(|text| about(text, colors)))
                .children(room.map(|text| about(text, colors))),
        )
    }

    fn render_back(&self, machine: &Machine, to: &str, cx: &mut Context<Self>) -> Vec<Div> {
        let colors = Colors::get(cx);
        let found = machine.snapshots.iter().find(|one| one.name == to);
        let at = found.map_or(0, |one| one.at);
        let new = self.name.read(cx).text().to_owned();
        let lost = if self.keep {
            format!(
                "{} is as it was at {} again. What changed since then is in the snapshot {new}, \
                 and only there. Your folders on this computer stay as they are.",
                machine.name,
                show::moment(at)
            )
        } else {
            show::lost_since(&machine.name, at)
        };
        let press = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.keep = !this.keep;
            cx.notify();
        });
        vec![
            group("What changes", colors).child(about(lost, colors)),
            form::switch(
                "keep",
                "Keep it as it is now, too",
                "As one more snapshot, to go back to.",
                self.keep,
                colors,
                |toggle| toggle.debug_selector(|| "keep".into()).on_click(press),
            ),
        ]
    }
}

fn about(text: impl Into<SharedString>, colors: Colors) -> Div {
    div().text_xs().text_color(colors.muted).child(text.into())
}

impl Render for SnapshotForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let press = cx.listener(|this, _: &ClickEvent, _, cx| this.go(cx));
        let machine = self.machine(cx).cloned();
        let name = |about| form::field("Name", &self.name, about, colors);
        let (title, mut groups, go) = match &self.purpose {
            Purpose::Take => (
                format!("Snapshot of {}", self.machine),
                vec![name("Lower-case letters, digits and dashes.")],
                main_button("go", "Take Snapshot", colors),
            ),
            Purpose::Back(to) => (
                format!("{} back to {to}", self.machine),
                machine
                    .as_ref()
                    .map(|machine| self.render_back(machine, to, cx))
                    .unwrap_or_default(),
                if self.keep {
                    main_button("go", "Go Back", colors)
                } else {
                    danger_button("go", "Go Back", colors)
                },
            ),
            Purpose::Second(from) => (
                match from {
                    Some(from) => format!("New machine from {from} of {}", self.machine),
                    None => format!("Duplicate {}", self.machine),
                },
                vec![
                    name("The folders of this computer that it sees are as in the first one."),
                    group("What is its own", colors)
                        .child(about(machines::THE_SAME_IN_BOTH, colors)),
                ],
                main_button("go", "Create Machine", colors),
            ),
        };
        if let Some(machine) = &machine {
            groups.extend(self.render_meanwhile(machine, colors));
            let folders = folders(machine, self.store.read(cx).snapshot());
            if self.purpose == Purpose::Take
                && let Some(text) = machines::not_in_it(&folders)
            {
                groups.push(group("What is not in it", colors).child(about(text, colors)));
            }
        }
        let frame = form::frame(
            title.into(),
            self.problem.clone(),
            Content::Groups(groups),
            Some(div().child(go.on_click(press))),
            window,
            cx,
        );
        div()
            .size_full()
            .track_focus(&self.keys)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(FormEvent::Close);
                    cx.stop_propagation();
                }
            }))
            .child(frame)
    }
}

#[cfg(test)]
mod tests;
