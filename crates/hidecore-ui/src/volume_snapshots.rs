//! Snapshots of volumes on their page (ADR 0051): the section of a volume's pane that has them,
//! what is asked before its files are copied, and what goes with a volume that is deleted.

use std::io;

use gpui::{
    App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement,
    KeyDownEvent, PromptButton, PromptLevel, Render, SharedString, Subscription, Window, div,
    prelude::*,
};
use hidecore_client::control::Client;
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::show::{self, Size, VolumeRow};
use hidecore_client::volume_snapshots::{self as snapshots, of_those};
use hidecore_client::{machines, volumes};
use hidecore_core::machine::check_snapshot_name;
use hidecore_core::volumes::{
    PROJECT, Quiet, SnapshotJob, VolumeNow, VolumeSnapshot, is_over_in_time, is_short,
};

use crate::extra::{Does, Offer};
use crate::form::{self, Content, FormEvent};
use crate::list::Kind;
use crate::pane::{FactsPane, PaneEvent, group};
use crate::shown;
use crate::store::Store;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::volumes::Volumes;
use crate::widgets::{button, danger_button, main_button, segmented};
use crate::work::Job;

/// What the files are copied for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Purpose {
    Take,
    /// To the snapshot of this name.
    Back(String),
    /// A second volume, of a snapshot or of the volume as it is.
    Second(Option<String>),
}

impl Purpose {
    /// Opens the form for it, about the volume of this name.
    pub fn offer(self, label: &'static str, volume: &str) -> Offer {
        let volume = volume.to_owned();
        Offer::edit(label, move |store, window, cx| {
            VolumeForm::new(self.clone(), volume.clone(), store, window, cx)
        })
    }

    /// The snapshot whose files are copied, if it is not the volume as it is.
    fn from(&self) -> Option<&str> {
        match self {
            Self::Take => None,
            Self::Back(from) => Some(from),
            Self::Second(from) => from.as_deref(),
        }
    }
}

fn about(text: impl Into<SharedString>, colors: Colors) -> Div {
    div().text_xs().text_color(colors.muted).child(text.into())
}

/// What a copy is of, as the engine sees it.
enum Seen {
    /// It adds up what the files take.
    Looking,
    Is(Box<VolumeNow>),
    /// Why it did not say.
    Not(SharedString),
}

/// What the containers that write to the volume do meanwhile.
enum Meanwhile {
    /// There are none, or what is copied is a snapshot.
    Nothing,
    /// This is done without a question.
    StandStill,
    /// They are paused or stopped as this says. The user may choose if both can be.
    Is(Quiet, bool),
    /// Why neither can be.
    Neither(String),
}

pub struct VolumeForm {
    store: Entity<Store>,
    volume: String,
    purpose: Purpose,
    /// Of the snapshot, or of the second volume.
    name: Entity<TextField>,
    /// Whether what it is now is kept when it goes back.
    keep: bool,
    /// Whether the containers are paused where the user can choose.
    pause: bool,
    seen: Seen,
    /// The containers that had it when the engine looked: with others it looks again.
    users: Vec<(String, bool)>,
    problem: Option<SharedString>,
    /// Has the keyboard where there is no name to type.
    keys: FocusHandle,
    _heard: [Subscription; 2],
}

impl EventEmitter<FormEvent> for VolumeForm {}

/// The containers that have a volume, and whether each is up.
fn users(volume: &str, snapshot: &Snapshot) -> Vec<(String, bool)> {
    let all = snapshot.containers.iter();
    let all = all.filter(|one| one.volumes.iter().any(|name| name == volume));
    all.map(|one| (one.id.clone(), one.state.is_up())).collect()
}

impl VolumeForm {
    /// It has the keyboard.
    pub fn new(
        purpose: Purpose,
        volume: String,
        store: Entity<Store>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let snapshot = store.read(cx).snapshot();
        let (free, about) = if let Purpose::Second(_) = purpose {
            let is_taken = |name: &str| snapshot.volumes.iter().any(|one| one.name == name);
            (volumes::free_name(&volume, is_taken), "Name of the volume")
        } else {
            let mut kept = snapshot.kept_volumes.iter();
            let kept = kept.find(|one| one.volume == volume);
            let kept = kept.map_or(&[][..], |one| &one.snapshots);
            let kept: Vec<_> = kept.iter().map(|one| one.snapshot.clone()).collect();
            (machines::snapshot_name(&kept), "Name of the snapshot")
        };
        let users = users(&volume, snapshot);
        let name = cx.new(|cx| TextField::new("", about, window, cx));
        name.update(cx, |name, cx| name.set_text(&free, cx));
        let mut form = Self {
            _heard: [
                shown::subscribe(&name, cx, Self::heard),
                cx.observe(&store, |this, _, cx| this.look_again(cx)),
            ],
            store,
            volume,
            purpose,
            name,
            keep: true,
            pause: false,
            seen: Seen::Looking,
            users,
            problem: None,
            keys: cx.focus_handle(),
        };
        form.look(cx);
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

    /// Containers may start or stop while it is open: who stands still is said before.
    fn look_again(&mut self, cx: &mut Context<Self>) {
        let users = users(&self.volume, self.store.read(cx).snapshot());
        if users != self.users {
            self.users = users;
            self.look(cx);
        }
        cx.notify();
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let Some(control) = store.live().map(|live| live.sockets().control.clone()) else {
            self.seen = Seen::Not("hideCore is not running".into());
            return;
        };
        self.seen = Seen::Looking;
        let (volume, users) = (self.volume.clone(), self.users.clone());
        let asked = cx.background_spawn(async move {
            let client = Client::connect(&control)?;
            let mut client = client.ok_or_else(|| io::Error::other("hideCore is not running"))?;
            snapshots::now(&mut client, &volume)
        });
        cx.spawn(async move |this, cx| {
            let answer = asked.await;
            let _ = this.update(cx, |this, cx| {
                // Of those who have it now, and not of who had it before.
                if this.users == users {
                    this.seen = match answer {
                        Ok(now) => Seen::Is(Box::new(now)),
                        Err(error) => Seen::Not(error.to_string().into()),
                    };
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn say(&mut self, problem: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.problem = Some(problem.into());
        cx.notify();
    }

    /// What is copied, in bytes.
    fn size(&self, now: &VolumeNow) -> u64 {
        match self.purpose.from() {
            Some(from) => find(now, from).map_or(0, |one| one.snapshot.size),
            None => now.size,
        }
    }

    fn has_room(&self, now: &VolumeNow) -> bool {
        now.clones || self.size(now) <= now.room
    }

    fn meanwhile(&self, now: &VolumeNow) -> Meanwhile {
        let writers = || now.containers.iter().filter(|one| one.writes);
        if self.purpose.from().is_some() || writers().next().is_none() {
            return Meanwhile::Nothing;
        }
        if is_short(now.clones, now.size) {
            return Meanwhile::StandStill;
        }
        let goes = writers().find(|one| one.goes);
        match (goes, is_over_in_time(now.clones, now.size)) {
            (None, false) => Meanwhile::Is(Quiet::Stop, false),
            (None, true) if self.pause => Meanwhile::Is(Quiet::Pause, true),
            (None, true) => Meanwhile::Is(Quiet::Stop, true),
            (Some(_), true) => Meanwhile::Is(Quiet::Pause, false),
            (Some(one), false) => Meanwhile::Neither(format!(
                "The copy takes longer than a container can be paused, and Docker deletes {} \
                 when it stops. Stop it yourself first.",
                one.runs.container
            )),
        }
    }

    /// What is in the way of what it is for, as the engine saw it.
    fn wrong(&self, now: &VolumeNow, name: &str, cx: &App) -> Option<String> {
        if let Some(why) = &now.refused {
            return Some(format!("hideCore cannot do this: {why}."));
        }
        let from = self.purpose.from();
        if let Some(from) = from
            && find(now, from).is_none()
        {
            return Some(format!("The snapshot {from} is not there any more."));
        }
        if from.is_none() && now.made.is_none() {
            return Some(format!(
                "There is no volume named {} any more.",
                self.volume
            ));
        }
        let of_a_name = match &self.purpose {
            Purpose::Take => check_snapshot_name(name).err().or_else(|| {
                find(now, name).map(|_| "the volume has a snapshot called that".into())
            }),
            Purpose::Second(_) if !volumes::is_name(name) => Some(volumes::NAMES.to_owned()),
            Purpose::Second(_) => {
                let mut all = self.store.read(cx).snapshot().volumes.iter();
                let is_taken = all.any(|one| one.name == name);
                is_taken.then(|| format!("there is a volume named {name} already"))
            }
            Purpose::Back(_) => None,
        };
        if let Some(wrong) = of_a_name {
            return Some(format!("The name: {wrong}."));
        }
        if !self.has_room(now) {
            return Some("There is too little room on the disk.".to_owned());
        }
        if let Purpose::Back(_) = self.purpose {
            let mut up = now.containers.iter().filter(|one| one.is_up);
            return up
                .find(|one| one.goes)
                .map(|one| would_not_return(&one.runs.container));
        }
        match self.meanwhile(now) {
            Meanwhile::Neither(why) => Some(why),
            _ => None,
        }
    }

    fn go(&mut self, cx: &mut Context<Self>) {
        let name = self.name.read(cx).text().trim().to_owned();
        let job = match &self.seen {
            Seen::Looking => {
                let still = format!("hideCore is still looking at {}.", self.volume);
                return self.say(still, cx);
            }
            Seen::Not(why) => {
                let why = format!("Could not look at {}: {why}", self.volume);
                self.look(cx);
                return self.say(why, cx);
            }
            Seen::Is(now) => match self.wrong(now, &name, cx) {
                Some(wrong) => return self.say(wrong, cx),
                None => self.job(now, name),
            },
        };
        let work = begin(&self.store, job, cx);
        cx.emit(FormEvent::Began(work));
    }

    /// What the engine is asked for. `new` is the name of what comes of it.
    fn asked(&self, now: &VolumeNow, new: String) -> SnapshotJob {
        let volume = self.volume.clone();
        let quiet = match self.meanwhile(now) {
            Meanwhile::Is(quiet, _) => quiet,
            // That was said. Since then the volume may have grown over what is short.
            Meanwhile::StandStill => Quiet::Pause,
            Meanwhile::Nothing | Meanwhile::Neither(_) => Quiet::Short,
        };
        match &self.purpose {
            Purpose::Take => SnapshotJob::Take {
                volume,
                snapshot: new,
                quiet,
            },
            Purpose::Back(to) => SnapshotJob::Back {
                volume,
                snapshot: to.clone(),
                keep: (self.keep && now.made.is_some()).then_some(new),
            },
            Purpose::Second(from) => SnapshotJob::Copy {
                volume,
                from: from.clone(),
                to: new,
                quiet,
            },
        }
    }

    fn job(&self, now: &VolumeNow, new: String) -> Job {
        let volume = &self.volume;
        let job = self.asked(now, new.clone());
        let (doing, what, done) = match &job {
            SnapshotJob::Take { .. } => (
                format!("Taking a snapshot of {volume}"),
                format!("take a snapshot of {volume}"),
                vec![format!("{volume} has the snapshot {new}.")],
            ),
            SnapshotJob::Back { snapshot, keep, .. } => (
                format!("Going back to {snapshot}"),
                format!("take {volume} back to {snapshot}"),
                std::iter::once(format!("{volume} is as it was in {snapshot}."))
                    .chain(keep.iter().map(|keep| {
                        format!("As {volume} was until now, it is in the snapshot {keep}.")
                    }))
                    .collect(),
            ),
            SnapshotJob::Copy { .. } => (
                format!("Making {new}"),
                format!("make {new}"),
                vec![format!(
                    "The volume {new} is there. It belongs to no project."
                )],
            ),
        };
        Job::new(doing, what, move |sockets, worker| {
            snapshots::at_work(&sockets.control, job, worker)?;
            done.into_iter().for_each(|line| worker.say(line));
            Ok(())
        })
    }

    /// What it means for the containers and for the disk.
    fn render_meanwhile(&self, now: &VolumeNow, cx: &mut Context<Self>) -> Div {
        const HOW: [(bool, &str); 2] = [(false, "Stop and Start Again"), (true, "Pause")];
        let colors = Colors::get(cx);
        let writers = || of_those(now, |one| one.writes);
        let (does, can_choose) = match self.meanwhile(now) {
            Meanwhile::Nothing => (None, false),
            Meanwhile::StandStill | Meanwhile::Is(Quiet::Pause | Quiet::Short, false) => {
                (snapshots::stand_still(writers()), false)
            }
            Meanwhile::Is(Quiet::Stop, can_choose) => (snapshots::stops(writers()), can_choose),
            Meanwhile::Is(_, can_choose) => {
                let still = snapshots::stand_still(writers()).unwrap_or_default();
                let most = "It is given up if it takes longer than 30 s.";
                (Some(format!("{still} {most}")), can_choose)
            }
            Meanwhile::Neither(why) => (Some(why), false),
        };
        let this = cx.weak_entity();
        let choose = move |pause: bool, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                (this.pause, this.problem) = (pause, None);
                cx.notify();
            });
        };
        let choice = can_choose.then(|| {
            let how = segmented("Containers meanwhile", &HOW, self.pause, choose, colors);
            div().flex().child(how)
        });
        let also = match self.purpose.from() {
            None => snapshots::also(now),
            Some(_) => Vec::new(),
        };
        let size = self.size(now);
        let room = match &self.purpose {
            _ if !self.has_room(now) => Some(format!(
                "A copy takes {}, and the disk has only {} for it.",
                Size(size),
                Size(now.room)
            )),
            // It takes nothing more than before, once the files of now are gone.
            Purpose::Back(_) if now.clones => None,
            _ => {
                let of = VolumeNow {
                    size,
                    ..now.clone()
                };
                Some(snapshots::takes(&self.volume, &of))
            }
        };
        let title = match does {
            Some(_) => "Meanwhile",
            None => "On the disk",
        };
        group(title, colors)
            .children(does.map(|text| about(text, colors)))
            .children(choice)
            .children(also.into_iter().map(|text| about(text, colors)))
            .children(room.map(|text| about(text, colors)))
    }

    fn render_back(&self, now: &VolumeNow, to: &str, cx: &mut Context<Self>) -> Vec<Div> {
        let colors = Colors::get(cx);
        let volume = &self.volume;
        let Some(found) = find(now, to) else {
            return Vec::new();
        };
        let then = show::moment(found.snapshot.at);
        let new = self.name.read(cx).text().to_owned();
        let up = of_those(now, |one| one.is_up);
        let changes = if now.made.is_none() {
            let project = found.of.labels.get(PROJECT);
            let project = project.map(|name| format!(" It belongs to the project {name} again."));
            vec![format!(
                "{volume} is deleted. This makes it again, as it was at {then}.{}",
                project.unwrap_or_default()
            )]
        } else if self.keep {
            let is = format!(
                "{volume} is as it was at {then} again. What changed since then is in the \
                 snapshot {new}, and only there."
            );
            snapshots::stops(up).into_iter().chain([is]).collect()
        } else {
            vec![snapshots::lost_since(volume, now, found.snapshot.at)]
        };
        let changes = changes.into_iter().map(|text| about(text, colors));
        let different = snapshots::different(volume, found, now);
        let different = (!different.is_empty()).then(|| {
            let different = different.into_iter().map(|text| about(text, colors));
            group("What is not as it was then", colors).children(different)
        });
        let press = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.keep = !this.keep;
            cx.notify();
        });
        let keep = now.made.is_some().then(|| {
            form::switch(
                "keep",
                "Keep it as it is now, too",
                "As one more snapshot, to go back to.",
                self.keep,
                colors,
                |toggle| toggle.debug_selector(|| "keep".into()).on_click(press),
            )
        });
        std::iter::once(group("What changes", colors).children(changes))
            .chain(different)
            .chain(keep)
            .collect()
    }
}

fn would_not_return(container: &str) -> String {
    format!(
        "Docker deletes {container} when it stops, so it could not be started again. Stop it \
         yourself first."
    )
}

fn find<'a>(now: &'a VolumeNow, snapshot: &str) -> Option<&'a VolumeSnapshot> {
    let mut all = now.snapshots.iter();
    all.find(|one| one.snapshot.name == snapshot)
}

/// Begins work on a volume, after which the sizes and the snapshots are others.
fn begin<F>(store: &Entity<Store>, job: Job, cx: &mut Context<F>) -> Entity<crate::work::Work> {
    store.update(cx, |store, cx| {
        let work = store.begin(Volumes::NAME, job, cx);
        cx.observe(&work, |store, work, cx| {
            if work.read(cx).is_over()
                && let Some(live) = store.live()
            {
                live.read_volume_sizes();
            }
        })
        .detach();
        work
    })
}

impl Render for VolumeForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let press = cx.listener(|this, _: &ClickEvent, _, cx| this.go(cx));
        let volume = &self.volume;
        let name = |about| form::field("Name", &self.name, about, colors);
        let now = match &self.seen {
            Seen::Is(now) => Some(now),
            _ => None,
        };
        let loses = now.is_some_and(|now| now.made.is_some()) && !self.keep;
        let (title, mut groups, go) = match &self.purpose {
            Purpose::Take => (
                format!("Snapshot of {volume}"),
                vec![name("Lower-case letters, digits and dashes.")],
                main_button("go", "Take Snapshot", colors),
            ),
            Purpose::Back(to) => (
                format!("{volume} back to {to}"),
                now.map(|now| self.render_back(now, to, cx))
                    .unwrap_or_default(),
                if loses {
                    danger_button("go", "Go Back", colors)
                } else {
                    main_button("go", "Go Back", colors)
                },
            ),
            Purpose::Second(from) => (
                match from {
                    Some(from) => format!("New volume from {from} of {volume}"),
                    None => format!("Duplicate {volume}"),
                },
                vec![name(
                    "A volume of its own, in no project, with all that is in this one.",
                )],
                main_button("go", "Create Volume", colors),
            ),
        };
        groups.push(match &self.seen {
            Seen::Is(now) => self.render_meanwhile(now, cx),
            Seen::Looking => about("Looking at how much there is to copy.", colors),
            Seen::Not(why) => about(format!("Could not look at {volume}: {why}"), colors),
        });
        let frame = form::frame(
            title.into(),
            self.problem.clone(),
            Content::Groups(groups),
            Some(div().child(go.on_click(press))),
            window,
            cx,
        );
        held(frame, &self.keys, cx)
    }
}

/// `frame` as a form has it: Escape closes it wherever the keyboard is in it.
fn held<F: EventEmitter<FormEvent>>(
    frame: impl IntoElement,
    keys: &FocusHandle,
    cx: &mut Context<F>,
) -> Div {
    div()
        .size_full()
        .track_focus(keys)
        .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" {
                cx.emit(FormEvent::Close);
                cx.stop_propagation();
            }
        }))
        .child(frame)
}

/// The snapshots of a volume in its pane, the newest first, and the button that takes one.
pub fn section(row: &VolumeRow, cx: &mut Context<FactsPane<Volumes>>) -> Option<Div> {
    if row.used.item.is_elsewhere {
        return None;
    }
    let colors = Colors::get(cx);
    let edit = |id: SharedString, label: &'static str, purpose: Purpose| {
        let Does::Edit(edit) = purpose.offer(label, row.name()).does else {
            unreachable!("it is a form");
        };
        let selector = id.to_string();
        button(id, label, colors)
            .debug_selector(move || selector)
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(PaneEvent::Edit(edit.clone()))))
    };
    let take = row
        .is_there
        .then(|| edit("take-snapshot".into(), "Take a Snapshot…", Purpose::Take));
    let rows = row.snapshots.iter().rev().map(|one| {
        let name = one.snapshot.name.clone();
        let id = |what: &str| SharedString::from(format!("{what}-{name}"));
        let delete = {
            let (volume, name) = (row.name().to_owned(), name.clone());
            let selector = id("delete").to_string();
            let delete = button(id("delete"), "Delete…", colors);
            delete
                .debug_selector(move || selector)
                .on_click(cx.listener(move |_, _, window, cx| {
                    ask_to_forget(volume.clone(), name.clone(), window, cx)
                }))
        };
        let taken = show::moment(one.snapshot.at);
        let project = one.of.labels.get(PROJECT);
        let project = project.map(|name| format!(" for the project {name}"));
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
                    .child(about(
                        format!("{taken}, {}", Size(one.snapshot.size)),
                        colors,
                    ))
                    .child(about(
                        format!(
                            "Of the volume made at {}{}",
                            show::moment(one.of.made),
                            project.unwrap_or_default()
                        ),
                        colors,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(edit(id("back"), "Go Back…", Purpose::Back(name.clone())))
                    .child(edit(
                        id("second"),
                        "New Volume…",
                        Purpose::Second(Some(name.clone())),
                    ))
                    .child(delete),
            )
    });
    let what = if row.is_there {
        "A copy of all its files, to go back to."
    } else {
        "The volume is deleted. Going back to one of these makes it again."
    };
    Some(
        group("Snapshots", colors)
            .child(about(format!("{what} {}", snapshots::NO_BACKUP), colors))
            .children(take.map(|take| div().flex().child(take)))
            .children(rows)
            .children((!row.snapshots.is_empty()).then(|| about(snapshots::SIZES, colors))),
    )
}

fn ask_to_forget(
    volume: String,
    snapshot: String,
    window: &mut Window,
    cx: &mut Context<FactsPane<Volumes>>,
) {
    let answer = window.prompt(
        PromptLevel::Warning,
        &format!("Delete the snapshot {snapshot} of {volume}?"),
        Some("What is only in it is lost. The volume and its other snapshots stay as they are."),
        &[PromptButton::ok("Delete"), PromptButton::cancel("Cancel")],
        cx,
    );
    cx.spawn(async move |this, cx| {
        if answer.await == Ok(0) {
            let what = format!("delete {snapshot}");
            let action = Action::ForgetVolumeSnapshots(volume, vec![snapshot]);
            let _ = this.update(cx, |this, cx| this.act(action, &what, cx));
        }
    })
    .detach();
}

/// That these snapshots stay when their volumes are deleted, if there are any.
pub fn they_stay<'a>(
    volumes: impl IntoIterator<Item = &'a str>,
    snapshot: &Snapshot,
) -> Option<String> {
    let volumes = volumes.into_iter();
    let has_any = |name: &&str| {
        let mut kept = snapshot.kept_volumes.iter();
        kept.any(|one| one.volume == *name && !one.snapshots.is_empty())
    };
    let names: Vec<_> = volumes.filter(has_any).collect();
    (!names.is_empty()).then(|| {
        format!(
            "The snapshots of {} stay, in Volumes.",
            crate::list::names(&names)
        )
    })
}

/// That Docker keeps a volume that containers have, if any does.
pub fn users_of(row: &VolumeRow) -> String {
    if row.used.by.is_empty() {
        return String::new();
    }
    let users = row.used.by.join(", ");
    format!("Docker keeps it while it is used by {users}. ")
}

/// Deletes a volume that has snapshots, and those only if the user says so.
pub struct DeleteVolume {
    store: Entity<Store>,
    row: VolumeRow,
    with_snapshots: bool,
    /// Docker is asked for it now.
    deleting: bool,
    problem: Option<SharedString>,
    keys: FocusHandle,
}

impl EventEmitter<FormEvent> for DeleteVolume {}

impl DeleteVolume {
    /// It has the keyboard.
    pub fn new(
        store: Entity<Store>,
        row: VolumeRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let keys = cx.focus_handle();
        window.focus(&keys, cx);
        Self {
            store,
            row,
            with_snapshots: false,
            deleting: false,
            problem: None,
            keys,
        }
    }

    fn action(&self) -> Action {
        let name = self.row.name().to_owned();
        if !self.with_snapshots {
            return Action::RemoveVolume(name);
        }
        // Those that were shown, and no other.
        let snapshots = self.row.snapshots.iter();
        let snapshots = snapshots.map(|one| one.snapshot.name.clone()).collect();
        Action::RemoveVolumeAndSnapshots(name, snapshots)
    }

    fn go(&mut self, cx: &mut Context<Self>) {
        if self.deleting {
            return;
        }
        let (id, deed) = (self.row.name().to_owned(), self.action().into());
        let done = self.store.update(cx, |store, cx| {
            store.act_on(Volumes::NAME, id, "Deleting", deed, cx)
        });
        (self.deleting, self.problem) = (true, None);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let done = done.await;
            let _ = this.update(cx, |this, cx| {
                this.deleting = false;
                match done {
                    Ok(()) => cx.emit(FormEvent::Close),
                    Err(error) => {
                        let name = this.row.name();
                        this.problem = Some(format!("Could not delete {name}: {error}").into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for DeleteVolume {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let row = &self.row;
        let press = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.with_snapshots = !this.with_snapshots;
            cx.notify();
        });
        let lost = format!("{}What is in it now is lost.", users_of(row));
        let (title, stay) = if row.snapshots.len() == 1 {
            ("Delete its snapshot, too", "If it stays, going back to it")
        } else {
            (
                "Delete its snapshots, too",
                "If they stay, going back to one",
            )
        };
        let (count, size) = (row.count(), Size(row.kept()));
        let snapshots = format!("{count}, {size}. {stay} makes the volume again.");
        let groups = vec![
            group("What is lost", colors).child(about(lost, colors)),
            form::switch(
                "with-snapshots",
                title,
                snapshots,
                self.with_snapshots,
                colors,
                |toggle| {
                    toggle
                        .debug_selector(|| "with-snapshots".into())
                        .on_click(press)
                },
            ),
        ];
        let go = cx.listener(|this, _: &ClickEvent, _, cx| this.go(cx));
        let label = if self.deleting { "Deleting" } else { "Delete" };
        let foot = danger_button("delete-volume", label, colors)
            .debug_selector(|| "go".into())
            .on_click(go);
        let frame = form::frame(
            format!("Delete the volume {}", row.name()).into(),
            self.problem.clone(),
            Content::Groups(groups),
            Some(div().child(foot)),
            window,
            cx,
        );
        held(frame, &self.keys, cx)
    }
}

#[cfg(test)]
mod tests;
