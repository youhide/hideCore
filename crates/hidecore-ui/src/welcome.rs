//! What a new user needs to know, on one page over the whole window: shown at
//! the first start, and again from the menu or Settings. It also brings
//! images and volumes from another engine (ADR 0016), which goes on when the
//! page is closed: a line under the sections says how far it is.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    AnyElement, ClickEvent, Context, Entity, EventEmitter, FontWeight, IntoElement, Render, Role,
    ScrollHandle, SharedString, Task, Window, div, prelude::*, px,
};
use hidecore_client::migrate::{self, Plan, Report, Side, Source, Tally};
use hidecore_client::show::{Mood, Size};
use hidecore_client::welcome::{self, Facts};
use hidecore_core::domains;
use hidecore_core::model::EngineState;
use hidecore_core::paths::Paths;

use crate::chrome;
use crate::daemon::{self, Start};
use crate::icons::{Icon, icon};
use crate::scroll_bar;
use crate::store::Store;
use crate::theme::Colors;
use crate::widgets::{Tone, button, dot, icon_button, main_button, progress_bar, spinner, strip};

/// Another engine can be opened, or a context switched, while the page shows.
const EVERY: Duration = Duration::from_secs(3);

/// How many failures the page has room for; the rest is only counted.
const FAILURES: usize = 3;

const BRING: &str = "Bring your images and volumes";

/// The page asks to be shown or closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WelcomeEvent {
    Show,
    Close,
}

/// Where bringing images and volumes is.
enum Moving {
    No,
    Looking,
    Found(Arc<Found>),
    Copying { tally: Tally, stop: Arc<AtomicBool> },
    Done(Report),
    Failed(String),
}

struct Found {
    source: Side,
    target: Side,
    /// Where the daemon in front of `target` listens.
    control: PathBuf,
    plan: Plan,
    /// Bytes free on the disk that has hideCore's.
    free: Option<u64>,
}

pub struct Welcome {
    store: Entity<Store>,
    facts: Option<Facts>,
    /// Why switching failed.
    problem: Option<String>,
    /// The engine that `moving` is about.
    source: Option<Source>,
    moving: Moving,
    /// The line under the sections was put away.
    dismissed: bool,
    scroll: ScrollHandle,
    work: Option<Task<()>>,
    reading: Option<Task<()>>,
}

impl EventEmitter<WelcomeEvent> for Welcome {}

fn places() -> Option<(Paths, std::path::PathBuf)> {
    Some((Paths::current()?, std::env::home_dir()?))
}

impl Welcome {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        Self {
            store,
            facts: None,
            problem: None,
            source: None,
            moving: Moving::No,
            dismissed: false,
            scroll: ScrollHandle::new(),
            work: None,
            reading: None,
        }
    }

    pub fn scroll(&self) -> &ScrollHandle {
        &self.scroll
    }

    /// Shown or closed. It looks at the computer only while it shows.
    pub fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        scroll_bar::to_top(&self.scroll);
        // How a copy ended was on the page.
        self.dismissed = !open && matches!(self.moving, Moving::Done(_));
        self.reading = open.then(|| {
            cx.spawn(async move |this, cx| {
                loop {
                    let read = cx.background_spawn(async {
                        places().map(|(paths, home)| Facts::read(&paths, &home))
                    });
                    let facts = read.await;
                    let updated = this.update(cx, |this, cx| {
                        if this.facts != facts {
                            this.facts = facts;
                            cx.notify();
                        }
                    });
                    if updated.is_err() {
                        return;
                    }
                    cx.background_executor().timer(EVERY).await;
                }
            })
        });
    }

    /// Makes hideCore the engine of Docker commands, or gives them back.
    fn switch(&mut self, to_hidecore: bool, cx: &mut Context<Self>) {
        let how = if to_hidecore {
            welcome::use_hidecore
        } else {
            welcome::use_before
        };
        self.change("Could not switch", how, cx);
    }

    /// Changes how this computer uses hideCore. `failed` begins what is said of an error.
    fn change(
        &mut self,
        failed: &'static str,
        how: fn(&Paths, &std::path::Path) -> std::io::Result<()>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let switched = cx.background_spawn(async move {
                let Some((paths, home)) = places() else {
                    return (Ok(()), None);
                };
                let result = how(&paths, &home);
                (result, Some(Facts::read(&paths, &home)))
            });
            let (result, facts) = switched.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.problem = None,
                    Err(error) => this.problem = Some(format!("{failed}: {error}")),
                }
                this.facts = facts;
                cx.notify();
            });
        })
        .detach();
    }

    /// Finds what there is to bring from `source`. Changes nothing.
    fn look(&mut self, source: Source, cx: &mut Context<Self>) {
        self.source = Some(source.clone());
        self.moving = Moving::Looking;
        cx.notify();
        self.work = Some(cx.spawn(async move |this, cx| {
            let look = cx.background_spawn(async move {
                let (paths, _) = places().ok_or_else(|| std::io::Error::other("no home folder"))?;
                let source = Side::connect(&source.name, &source.socket)?;
                let target = Side::connect("hideCore", &paths.docker_socket)?;
                let plan = migrate::plan(&source, &target, false)?;
                std::io::Result::Ok(Found {
                    source,
                    target,
                    control: paths.control_socket.clone(),
                    plan,
                    free: migrate::free_space(&paths.data_dir),
                })
            });
            let found = look.await;
            let _ = this.update(cx, |this, cx| {
                this.moving = match found {
                    Ok(found) => Moving::Found(Arc::new(found)),
                    Err(error) => Moving::Failed(error.to_string()),
                };
                cx.notify();
            });
        }));
    }

    fn copy(&mut self, found: Arc<Found>, cx: &mut Context<Self>) {
        let stop = Arc::new(AtomicBool::new(false));
        self.moving = Moving::Copying {
            tally: Tally::of(&found.plan),
            stop: stop.clone(),
        };
        self.dismissed = false;
        cx.notify();
        let (tell, mut told) = mpsc::unbounded();
        // It may take an hour: a thread of its own, not one of the few that
        // everything else in the app waits for.
        let copy = move || {
            let Found {
                source,
                target,
                control,
                plan,
                ..
            } = &*found;
            let mut hear = |event| {
                let _ = tell.unbounded_send(Ok(event));
            };
            let report = migrate::copy(source, target, control, plan, &stop, &mut hear);
            let _ = tell.unbounded_send(Err(report));
        };
        if let Err(error) = std::thread::Builder::new().name("copy".into()).spawn(copy) {
            self.moving = Moving::Failed(error.to_string());
            return;
        }
        self.work = Some(cx.spawn(async move |this, cx| {
            while let Some(news) = told.next().await {
                let updated = this.update(cx, |this, cx| {
                    match news {
                        Ok(event) => {
                            if let Moving::Copying { tally, .. } = &mut this.moving {
                                tally.hear(event);
                            }
                        }
                        Err(report) => {
                            this.moving = Moving::Done(report);
                            this.dismissed = false;
                        }
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
        }));
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Moving::Copying { stop, .. } = &self.moving {
            stop.store(true, Ordering::Relaxed);
            cx.notify();
        }
    }

    /// How the copy goes, under the sections, while the page is closed.
    pub fn line(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let from = &self.source.as_ref()?.name;
        let colors = Colors::get(cx);
        let show = button("show-copy", "Show", colors)
            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(WelcomeEvent::Show)));
        let (text, tone, close) = match &self.moving {
            Moving::Copying { tally, stop } => (
                copying(from, tally, stop.load(Ordering::Relaxed)),
                Tone::Going(Some(tally.part())),
                false,
            ),
            Moving::Done(report) if report.failed.is_empty() => {
                (done(from, report), Tone::News, true)
            }
            Moving::Done(report) => (done(from, report), Tone::Failed, true),
            _ => return None,
        };
        if self.dismissed {
            return None;
        }
        let close = close.then(|| {
            icon_button("dismiss-copy", Icon::Close, "Dismiss", colors)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.dismissed = true;
                    cx.notify();
                }))
                .into_any_element()
        });
        let actions = [Some(show.into_any_element()), close];
        let actions = actions.into_iter().flatten().collect();
        Some(strip("copy", text, tone, actions, colors).into_any_element())
    }

    fn engine(&self, cx: &mut Context<Self>) -> Row {
        let colors = Colors::get(cx);
        let store = self.store.read(cx);
        let snapshot = store.snapshot();
        let asked = match store.start() {
            Start::Going => Mood::Going,
            Start::Failed(_) => Mood::Bad,
            Start::NotAsked => Mood::Quiet,
        };
        let sleeps = "It starts when you log in, sleeps when nothing uses it, and wakes up by \
                      itself.";
        let (title, text) = match (snapshot.engine, store.start()) {
            (None, Start::Going) => (
                "Starting hideCore",
                if daemon::may_ask() {
                    daemon::PASSWORD
                } else if cfg!(target_os = "linux") {
                    "It becomes a service of your login: that is how Docker works with this \
                     window closed."
                } else if cfg!(windows) {
                    "It goes on in the background: that is how Docker works with this window \
                     closed."
                } else {
                    "macOS may say that hideCore runs in the background: that is how Docker \
                     works with this window closed."
                }
                .to_owned(),
            ),
            (None, Start::Failed(problem)) => ("hideCore could not start", problem.text.clone()),
            (None, Start::NotAsked) if store.waits() => (
                "hideCore is ready to start",
                format!(
                    "It becomes a service of your login: that is how Docker works with this \
                     window closed. {}",
                    daemon::PASSWORD
                ),
            ),
            (None, Start::NotAsked) => (
                "hideCore is not running",
                snapshot.problem.clone().unwrap_or_default(),
            ),
            (Some(EngineState::Starting), _) => (
                "Starting Linux",
                if let Some(waits) = &snapshot.problem {
                    waits
                } else if cfg!(not(target_os = "macos")) {
                    "The first start also unpacks the system that Docker runs in."
                } else {
                    "The first start also makes the disk that images and volumes are kept in."
                }
                .to_owned(),
            ),
            (Some(EngineState::Running), _) if !snapshot.loaded => (
                "Starting Docker",
                snapshot.problem.clone().unwrap_or_default(),
            ),
            (Some(EngineState::Running | EngineState::Frozen), _) => {
                ("hideCore is running", sleeps.to_owned())
            }
            (Some(EngineState::Stopped | EngineState::Stopping), _) => {
                ("hideCore is asleep", sleeps.to_owned())
            }
        };
        let can_start = snapshot.engine.is_none()
            && *store.start() != Start::Going
            && daemon::command().is_some();
        let steps = welcome::steps(snapshot, asked).map(|(part, mood)| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(dot(mood, colors))
                .child(part)
        });
        let steps = div()
            .flex()
            .gap_5()
            .pt_1()
            .text_xs()
            .text_color(colors.muted)
            .children(steps);
        let store = self.store.clone();
        Row {
            icon: Icon::Activity,
            title: title.into(),
            text,
            notes: Vec::new(),
            under: Some(steps.into_any_element()),
            control: can_start.then(|| {
                button("start", "Start hideCore", colors)
                    .on_click(move |_, _, cx| store.update(cx, Store::start_daemon))
                    .into_any_element()
            }),
        }
    }

    fn docker(&self, facts: &Facts, cx: &mut Context<Self>) -> Row {
        let colors = Colors::get(cx);
        let mut notes = Vec::new();
        let add = facts.add_to_path.as_ref().map(|folder| {
            notes.push(Note::Bad(format!(
                "Terminals find no docker command. hideCore brings one, in {}.",
                folder.display()
            )));
            let add = button("add-to-terminals", "Add It to Terminals", colors).on_click(
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    const FAILED: &str = "Could not add it";
                    this.change(FAILED, welcome::add_to_terminals, cx);
                }),
            );
            div().flex().pt_1().child(add).into_any_element()
        });
        if facts.brought {
            notes.push(Note::Quiet(
                "hideCore brought the docker command. A terminal that was open already does \
                 not know it: open a new one."
                    .into(),
            ));
        }
        let unfinished = self.store.read(cx).unfinished();
        notes.extend(unfinished.map(|why| Note::Bad(format!("Not all of it is set up: {why}"))));
        notes.extend(self.problem.clone().map(Note::Bad));
        let (text, control) = if facts.in_use {
            let back = facts.other.then(|| {
                button("switch-back", "Switch Back", colors)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.switch(false, cx)))
                    .into_any_element()
            });
            (
                "They go to hideCore: docker, Compose and buildx work here as you know them."
                    .to_owned(),
                back,
            )
        } else {
            let store = self.store.read(cx);
            // The start takes them once the engine answers.
            let soon = facts.first && store.unfinished().is_none();
            let switch = || {
                button("switch", "Switch to hideCore", colors)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.switch(true, cx)))
                    .into_any_element()
            };
            if soon {
                let going = *store.start() == Start::Going;
                (
                    "They go to hideCore from its first start on.".to_owned(),
                    (!going).then(switch),
                )
            } else {
                ("They go to another engine now.".to_owned(), Some(switch()))
            }
        };
        Row {
            icon: Icon::Terminal,
            title: "Docker commands".into(),
            text,
            notes,
            under: add,
            control,
        }
    }

    fn pages(&self, cx: &mut Context<Self>) -> Row {
        let colors = Colors::get(cx);
        let port = self.store.read(cx).snapshot().domains;
        let example = domains::address("web.shop", port.unwrap_or(80));
        Row {
            icon: Icon::Link,
            title: "Pages by name".into(),
            text: format!(
                "The service web of the project shop is at {example}, without publishing a port. \
                 Only this computer reaches it."
            ),
            notes: Vec::new(),
            under: None,
            control: port.map(|port| {
                let all = domains::address("", port);
                button("pages", "Open the List", colors)
                    .on_click(move |_, _, cx| cx.open_url(&all))
                    .into_any_element()
            }),
        }
    }

    /// What there is to bring from one engine.
    fn source(&self, index: usize, source: &Source, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let from = &source.name;
        let here = self
            .source
            .as_ref()
            .is_some_and(|one| one.socket == source.socket);
        // One at a time.
        let busy = matches!(self.moving, Moving::Looking | Moving::Copying { .. });
        let look = |id: &'static str, label: &'static str, cx: &mut Context<Self>| {
            let source = source.clone();
            (!busy && source.runs).then(|| {
                button(id, label, colors)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.look(source.clone(), cx);
                    }))
                    .into_any_element()
            })
        };
        let mut notes = Vec::new();
        let mut under = None;
        let (text, control) = match &self.moving {
            Moving::Looking if here => (
                format!("Looking at what {from} has…"),
                Some(spinner(px(16.), colors.accent).into_any_element()),
            ),
            Moving::Found(found) if here => {
                let plan = &found.plan;
                let left = plan.report.left("hideCore");
                notes.extend(left.into_iter().map(Note::Quiet));
                match plan.amounts() {
                    None => (format!("There is nothing to copy from {from}."), None),
                    Some(amounts) => {
                        let bytes = plan.bytes();
                        let free = match found.free {
                            Some(free) => format!(" This disk has {} free.", Size(free)),
                            None => String::new(),
                        };
                        let short = found.free.is_some_and(|free| free < bytes);
                        if short {
                            notes.insert(0, Note::Bad("They may not fit on this disk.".into()));
                        }
                        let mut users: Vec<_> = plan
                            .in_use()
                            .flat_map(|(_, users)| users.to_vec())
                            .collect();
                        users.sort();
                        users.dedup();
                        if !users.is_empty() {
                            notes.push(Note::Quiet(format!(
                                "In use by {}: stop what writes to a volume first, or its copy \
                                 may catch a write halfway.",
                                users.join(", ")
                            )));
                        }
                        let label = if short { "Copy Anyway" } else { "Copy" };
                        let found = found.clone();
                        let copy = button("copy", label, colors).on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| this.copy(found.clone(), cx),
                        ));
                        (
                            format!(
                                "{amounts}, which take {} at most.{free} Nothing changes in \
                                 {from}.",
                                Size(bytes)
                            ),
                            Some(copy.into_any_element()),
                        )
                    }
                }
            }
            Moving::Copying { tally, stop } if here => {
                let stopping = stop.load(Ordering::Relaxed);
                under = Some(progress_bar("Copied", Some(tally.part()), colors).into_any_element());
                let stop = (!stopping).then(|| {
                    button("stop-copy", "Stop", colors)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.stop(cx)))
                        .into_any_element()
                });
                (copying(from, tally, stopping), stop)
            }
            Moving::Done(report) if here => {
                let failures = report.failed.iter().take(FAILURES);
                notes.extend(failures.map(|(item, why)| Note::Bad(format!("{item}: {why}"))));
                if let Some(more) = report.failed.len().checked_sub(FAILURES + 1) {
                    notes.push(Note::Bad(format!("And {} more.", more + 1)));
                }
                let again = if report.stopped || !report.failed.is_empty() {
                    look("copy-rest", "Copy the Rest", cx)
                } else {
                    None
                };
                let mut text = format!("{} All of it is still there too.", done(from, report));
                if again.is_none() {
                    text.push_str(" Make the containers again here, with docker compose up.");
                }
                (text, again)
            }
            Moving::Failed(problem) if here => {
                notes.push(Note::Bad(daemon::sentence(problem)));
                (
                    format!("Could not see what {from} has."),
                    look("look-again", "Try Again", cx),
                )
            }
            _ => (
                format!(
                    "They can be copied here from {from}. Nothing changes there, and you see \
                     how much there is first."
                ),
                look("look", "See What There Is", cx),
            ),
        };
        let row = Row {
            icon: Icon::Volume,
            title: if from == welcome::OTHER {
                BRING.into()
            } else {
                format!("{BRING} from {from}").into()
            },
            text,
            notes,
            under,
            control,
        };
        row.render(("source", index), colors)
    }

    fn rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let colors = Colors::get(cx);
        let mut rows = vec![self.engine(cx).render("engine", colors)];
        let Some(facts) = &self.facts else {
            return rows;
        };
        rows.push(self.docker(facts, cx).render("docker", colors));
        let mut sources = facts.sources.clone();
        // One that was closed since still has its news to tell.
        if let Some(source) = &self.source
            && !matches!(self.moving, Moving::No)
            && !sources.iter().any(|one| one.socket == source.socket)
        {
            let runs = false;
            sources.push(Source {
                runs,
                ..source.clone()
            });
        }
        if facts.closed && sources.is_empty() {
            let closed = Row {
                icon: Icon::Volume,
                title: BRING.into(),
                text: "The Docker engine you used before is closed. Open it, and what it has \
                       can be copied here."
                    .to_owned(),
                notes: Vec::new(),
                under: None,
                control: None,
            };
            rows.push(closed.render("closed", colors));
        }
        let sources = sources.iter().enumerate();
        rows.extend(sources.map(|(index, source)| self.source(index, source, cx)));
        if facts.pages {
            rows.push(self.pages(cx).render("names", colors));
        }
        // Only macOS asks. The testing build shows how it looks elsewhere.
        if cfg!(target_os = "macos") || cfg!(feature = "testing") {
            let folders = Row {
                icon: Icon::Folder,
                title: "Folders macOS asks about".into(),
                text: "When a container first mounts a folder on another disk, or in Documents, \
                       Desktop or Downloads, macOS asks whether hideCore may read it. The \
                       container waits for your answer."
                    .to_owned(),
                notes: Vec::new(),
                under: None,
                control: None,
            };
            rows.push(folders.render("folders", colors));
        }
        rows
    }
}

/// `Copying from the other engine, 3 of 16: volume shop_db, 1.2 GB`.
fn copying(from: &str, tally: &Tally, stopping: bool) -> String {
    if stopping {
        return "Stopping. What is half copied is removed.".to_owned();
    }
    format!("Copying from {from}, {}", tally.line())
}

fn done(from: &str, report: &Report) -> String {
    let copied = match report.copied() {
        Some(copied) => format!("Copied {copied} from {from}."),
        None => format!("Copied nothing from {from}."),
    };
    match (report.failed.len(), report.stopped) {
        (0, false) => copied,
        (0, true) => format!("Stopped. {copied}"),
        (failed, _) => format!("{copied} {failed} could not be copied."),
    }
}

enum Note {
    Quiet(String),
    Bad(String),
}

/// One thing to know, and what can be done about it.
struct Row {
    icon: Icon,
    title: SharedString,
    text: String,
    notes: Vec<Note>,
    under: Option<AnyElement>,
    control: Option<AnyElement>,
}

impl Row {
    fn render(self, id: impl Into<gpui::ElementId>, colors: Colors) -> AnyElement {
        let label = SharedString::from(format!("{}. {}", self.title, self.text));
        let notes = self.notes.into_iter().map(|note| {
            let (text, color) = match note {
                Note::Quiet(text) => (text, colors.muted),
                Note::Bad(text) => (text, colors.bad),
            };
            div().text_xs().text_color(color).child(text)
        });
        div()
            .id(id)
            .role(Role::Group)
            .aria_label(label)
            .flex()
            .gap_4()
            .px_4()
            .py_3()
            .child(
                div()
                    .flex_none()
                    .pt(px(3.))
                    .child(icon(self.icon, px(16.), colors.accent)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(self.title),
                    )
                    .when(!self.text.is_empty(), |row| {
                        row.child(div().text_xs().text_color(colors.muted).child(self.text))
                    })
                    .children(notes)
                    .children(self.under),
            )
            .children(
                self.control
                    .map(|control| div().flex().flex_none().items_center().child(control)),
            )
            .into_any_element()
    }
}

impl Render for Welcome {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let rows = self.rows(cx);
        let last = rows.len() - 1;
        let rows = rows.into_iter().enumerate().map(|(index, row)| {
            div()
                .when(index != last, |row| {
                    row.border_b_1().border_color(colors.border.opacity(0.6))
                })
                .child(row)
        });
        let done = main_button("done", "Start Using hideCore", colors)
            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(WelcomeEvent::Close)));
        let page = div()
            .mx_auto()
            .w_full()
            .max_w(px(800.))
            .px_6()
            .pb_6()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .id("welcome-title")
                    .role(Role::Heading)
                    .aria_level(1)
                    .aria_label("Welcome to hideCore")
                    .text_2xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Welcome to hideCore"),
            )
            .child(
                div()
                    .rounded_lg()
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.card)
                    .children(rows),
            );
        let round = chrome::Frame::of(window);
        round
            .round(div(), true, true)
            .size_full()
            .flex()
            .flex_col()
            .child(chrome::bar("welcome-bar", colors).border_color(gpui::transparent_black()))
            .child(
                div()
                    .id("welcome")
                    .role(Role::Main)
                    .aria_label("Welcome to hideCore")
                    .flex_1()
                    .min_h_0()
                    .child(scroll_bar::page("welcome-page", "Welcome", page).with(&self.scroll)),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .py_4()
                    .border_t_1()
                    .border_color(colors.border)
                    .child(done),
            )
    }
}
