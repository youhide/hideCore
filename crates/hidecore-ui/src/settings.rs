//! The Settings section: `config.toml`, changed key by key, as the user wrote
//! the rest of it. What the file says is what shows, also after an editor
//! changed it.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, EventEmitter, FontWeight, IntoElement,
    PathPromptOptions, PromptButton, PromptLevel, Render, Role, ScrollHandle, SharedString,
    Subscription, Task, Window, div, prelude::*, px,
};
use hidecore_client::config::{self, Change};
use hidecore_client::{shell, show};
use hidecore_core::config::{Appearance, ByteSize, Config, FreezePolicy};
use hidecore_core::desktop::NoWindows;
use hidecore_core::machine::Share;
use hidecore_core::model::{Certificates, Https};
use hidecore_core::paths::Paths;
use hidecore_platform::Host;

use crate::acknowledgements::{Acknowledgements, Closed};
use crate::daemon::{self, Start};
use crate::engine;
use crate::engines::Engines;
use crate::icons::Icon;
use crate::notifications;
use crate::scroll_bar;
use crate::shown;
use crate::store::Store;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::{self, Colors};
use crate::updates::Updates;
use crate::widgets::{
    Tone, button, caption, icon_button, problem_bar, segmented, stepper, strip, toggle,
};

mod compact;
mod computers;
mod docker;
mod kubernetes;
mod parts;
mod usb;

use compact::Compact;
use computers::Adding;
use docker::Known;
use kubernetes::Kubernetes;
pub use parts::Part;

const REVEAL: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else if cfg!(windows) {
    "Show in Explorer"
} else {
    "Show in Folder"
};

const GIB: u64 = 1 << 30;
/// In GiB.
const MEMORY: [u64; 14] = [1, 2, 3, 4, 6, 8, 12, 16, 24, 32, 48, 64, 96, 128];
const DISK: [u64; 10] = [16, 32, 64, 128, 256, 512, 1024, 2048, 4096, 8192];
/// In minutes.
const AFTER: [u64; 8] = [1, 2, 5, 10, 15, 30, 60, 120];

const FREEZE: [(FreezePolicy, &str); 3] = [
    (FreezePolicy::NoContainers, "Stop when empty"),
    (FreezePolicy::NoTraffic, "Pause too"),
    (FreezePolicy::Never, "Keep running"),
];

/// The step after `now`, up or down.
pub fn step(steps: impl DoubleEndedIterator<Item = u64>, now: u64, up: bool) -> Option<u64> {
    let mut steps = steps;
    if up {
        steps.find(|step| *step > now)
    } else {
        steps.rfind(|step| *step < now)
    }
}

/// `path` as the file holds it: from `~`, where it is in the home folder.
fn written(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(inside) if inside.as_os_str().is_empty() => "~".to_owned(),
        Some(inside) => Path::new("~").join(inside).display().to_string(),
        None => path.display().to_string(),
    }
}

/// `node_modules, packages/web/node_modules` as a list.
fn folders(text: &str) -> Vec<String> {
    let mut folders = Vec::new();
    for folder in text.split(',') {
        let folder = folder.trim().trim_end_matches('/').to_owned();
        if !folder.is_empty() && !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    folders
}

pub struct Settings {
    paths: Option<Paths>,
    /// What the file holds, or what is wrong with it. `None` until it is read.
    config: Option<Result<Config, String>>,
    /// What the daemon started with.
    applied: Option<Config>,
    /// How starting hideCore again goes, once that was asked for here.
    applying: Option<Start>,
    /// See [`Self::menu_bar`].
    menu_bar: Option<bool>,
    /// How the names over HTTPS do, for who asked for them.
    https: Option<Https>,
    /// Those of this computer that the engine trusts, as it last said.
    certificates: Option<Certificates>,
    no_windows: Option<NoWindows>,
    /// The controllers that the engine has to do without, as it last said.
    lacking: Vec<String>,
    host: Host,
    /// Those that a shell can open in.
    terminals: Vec<String>,
    filter: String,
    part: Part,
    /// How wide the settings are, as the window last had it.
    pub room: f32,
    problem: Option<SharedString>,
    /// The folders of each project, to be typed.
    projects: BTreeMap<String, (Entity<TextField>, Subscription)>,
    /// `None` until it was looked at.
    known: Option<Known>,
    looking: Option<Task<()>>,
    /// Whether the address was copied just now.
    copied: bool,
    copying: Option<Task<()>>,
    /// Reads and writes, one after the other.
    work: Option<Task<()>>,
    store: Entity<Store>,
    engines: Entity<Engines>,
    /// Another computer that is being added.
    adding: Option<Adding>,
    updates: Entity<Updates>,
    /// Over the settings while it is open.
    acknowledgements: Option<(Entity<Acknowledgements>, Subscription)>,
    compact: Entity<Compact>,
    kubernetes: Entity<Kubernetes>,
    /// Which of those is over the settings.
    over: Option<Over>,
    scroll: ScrollHandle,
    _subscriptions: [Subscription; 7],
}

/// Something long that has a page of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Over {
    Compact,
    Kubernetes,
}

/// Whether the engine runs in a VM of hideCore's own.
const OWN_VM: bool = cfg!(target_os = "macos");

/// Whether Linux programs can have windows on this system (ADR 0040).
pub const WINDOWS: bool = cfg!(any(target_os = "linux", target_os = "macos"));

pub const SEARCH_HINT: &str = "Search settings";

pub enum SettingsEvent {
    /// Another page shows, which the search is about from now on.
    SearchFor(&'static str),
}

impl EventEmitter<SettingsEvent> for Settings {}

impl Settings {
    pub fn new(
        store: &Entity<Store>,
        engines: Entity<Engines>,
        updates: Entity<Updates>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let compact = cx.new(|cx| Compact::new(store.clone(), cx));
        let kubernetes = cx.new(|cx| Kubernetes::new(store.clone(), cx));
        let mut this = Self {
            paths: Paths::current(),
            config: None,
            applied: None,
            applying: None,
            menu_bar: None,
            https: None,
            certificates: None,
            no_windows: None,
            lacking: Vec::new(),
            host: hidecore_platform::detect(),
            terminals: Vec::new(),
            filter: String::new(),
            part: Part::default(),
            room: 0.,
            problem: None,
            projects: BTreeMap::new(),
            known: None,
            looking: None,
            copied: false,
            copying: None,
            work: None,
            store: store.clone(),
            engines: engines.clone(),
            adding: None,
            updates,
            acknowledgements: None,
            compact: compact.clone(),
            kubernetes: kubernetes.clone(),
            over: None,
            scroll: ScrollHandle::new(),
            _subscriptions: [
                cx.observe(&compact, |_, _, cx| cx.notify()),
                cx.subscribe(&compact, |this: &mut Self, _, _: &compact::Closed, cx| {
                    this.over = None;
                    cx.notify();
                }),
                cx.observe(&kubernetes, |_, _, cx| cx.notify()),
                cx.subscribe(
                    &kubernetes,
                    |this: &mut Self, _, _: &kubernetes::Closed, cx| {
                        this.over = None;
                        cx.notify();
                    },
                ),
                cx.observe(&engines, |_, _, cx| cx.notify()),
                cx.observe(store, |this: &mut Self, store, cx| {
                    let start = store.read(cx).start().clone();
                    if this
                        .applying
                        .as_ref()
                        .is_some_and(|before| *before != start)
                    {
                        this.applying = Some(start).filter(|start| *start != Start::NotAsked);
                        // The engine may have taken others.
                        this.read(cx);
                        cx.notify();
                    }
                    let snapshot = store.read(cx).snapshot();
                    let https = snapshot.https.clone();
                    let config = snapshot.config.as_deref();
                    let applied = config.and_then(Config::of_engine);
                    if (&this.applied, &this.https) != (&applied, &https) {
                        (this.applied, this.https) = (applied, https);
                        cx.notify();
                    }
                }),
                // Back from an editor, maybe.
                shown::each(window, cx, |window, cx| {
                    cx.observe_window_activation(window, |this: &mut Self, window, cx| {
                        if window.is_window_active() {
                            this.look_at_computers(cx);
                            this.read(cx);
                        }
                    })
                }),
            ],
        };
        this.read(cx);
        this
    }

    /// Whether the app has an item in the menu bar. `None` until the file is read.
    pub fn menu_bar(&self) -> Option<bool> {
        self.menu_bar
    }

    /// `None` while another page is over the settings.
    pub fn scroll(&self, cx: &App) -> Option<ScrollHandle> {
        match &self.acknowledgements {
            Some(_) => None,
            None => Some(match self.over {
                Some(Over::Compact) => self.compact.read(cx).scroll().clone(),
                Some(Over::Kubernetes) => self.kubernetes.read(cx).scroll().clone(),
                None => self.scroll.clone(),
            }),
        }
    }

    /// How something long goes, or what came of it, while the page about it is not to be
    /// seen: the settings are not, unless they are `open`.
    pub fn away(&self, open: bool, cx: &App) -> Option<(String, Tone)> {
        if open && self.acknowledgements.is_none() {
            // The page or its row says it.
            return None;
        }
        let kubernetes = || self.kubernetes.read(cx).line();
        self.compact.read(cx).line().or_else(kubernetes)
    }

    /// Shows the page about that, once the settings are open.
    pub fn show_away(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.acknowledgements = None;
        match self.compact.read(cx).line() {
            Some(_) => self.show_compact(window, cx),
            None => self.show_kubernetes(None, window, cx),
        }
    }

    pub fn set_filter(&mut self, filter: &str, cx: &mut Context<Self>) {
        self.filter = filter.to_owned();
        scroll_bar::to_top(&self.scroll);
        if let Some((page, _)) = &self.acknowledgements {
            page.update(cx, |page, cx| page.set_filter(filter, cx));
        }
        // The search is about the settings.
        self.over = self.over.filter(|_| filter.is_empty());
        cx.notify();
    }

    /// The section was chosen in the sidebar.
    pub fn opened(&mut self, cx: &mut Context<Self>) {
        self.acknowledgements = None;
        self.over = if self.compact.read(cx).is_open() {
            Some(Over::Compact)
        } else {
            let is_open = self.kubernetes.read(cx).is_open();
            is_open.then_some(Over::Kubernetes)
        };
        self.kubernetes.update(cx, Kubernetes::look_at_room);
        self.compact.update(cx, Compact::forget);
        scroll_bar::to_top(&self.scroll);
        self.look_at_computers(cx);
        self.read(cx);
    }

    /// Reads the file again.
    pub fn read(&mut self, cx: &mut Context<Self>) {
        let look = |paths: &Paths| {
            let status = daemon::status();
            let of_engine =
                status.map(|status| (status.certificates, status.lacking, status.no_windows));
            let (certificates, lacking, no_windows) = of_engine.unwrap_or_default();
            (
                (config::read(paths), config::check(paths).is_ok()),
                (shell::terminals(), certificates, lacking, no_windows),
            )
        };
        self.work(cx, look, |this, ((result, right), looked), cx| {
            let known = (
                &this.terminals,
                &this.certificates,
                &this.lacking,
                &this.no_windows,
            );
            if known != (&looked.0, &looked.1, &looked.2, &looked.3) {
                (
                    this.terminals,
                    this.certificates,
                    this.lacking,
                    this.no_windows,
                ) = looked;
                cx.notify();
            }
            this.show(result, cx);
            this.are_right(right, cx);
        });
        self.look(None, cx);
    }

    fn change(&mut self, change: Change, cx: &mut Context<Self>) {
        self.problem = None;
        let change = move |paths: &Paths| {
            let config = config::change(paths, &change)?;
            Ok((config, config::check(paths).is_ok()))
        };
        self.work(
            cx,
            change,
            |this, result: Result<_, String>, cx| match result {
                Ok((config, right)) => {
                    this.show(Ok(config), cx);
                    this.are_right(right, cx);
                }
                // The file is as it was: so is what shows, besides the problem.
                Err(problem) => {
                    this.problem = Some(problem.into());
                    this.projects.clear();
                    cx.notify();
                }
            },
        );
    }

    /// Does `what` with the file away from the window, after what was asked
    /// before.
    fn work<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        what: impl FnOnce(&Paths) -> T + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        let Some(paths) = self.paths.clone() else {
            return;
        };
        let before = self.work.take();
        self.work = Some(cx.spawn(async move |this, cx| {
            if let Some(before) = before {
                before.await;
            }
            let result = cx.background_spawn(async move { what(&paths) }).await;
            let _ = this.update(cx, |this, cx| then(this, result, cx));
        }));
    }

    fn show(&mut self, config: Result<Config, String>, cx: &mut Context<Self>) {
        if self.config.as_ref() == Some(&config) {
            return;
        }
        self.menu_bar = Some(has_an_item(&config, self.menu_bar));
        if let Ok(config) = &config {
            theme::choose(config.app.theme, cx);
            // The next frame makes them again, with what they hold now.
            let before = match &self.config {
                Some(Ok(before)) => Some(&before.hybrid),
                _ => None,
            };
            if before != Some(&config.hybrid) {
                self.projects.clear();
            }
        }
        self.config = Some(config);
        self.problem = None;
        cx.notify();
    }

    /// Whether the engine would start with what the file holds. One that could not for it is
    /// told of until then, and no longer.
    fn are_right(&mut self, right: bool, cx: &mut Context<Self>) {
        if right {
            self.store.update(cx, Store::settings_are_right);
        }
    }

    /// The field with a project's folders.
    fn project_field(
        &mut self,
        project: &str,
        now: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextField> {
        if let Some((field, _)) = self.projects.get(project) {
            return field.clone();
        }
        let text = now.join(", ");
        let label = format!("Folders of {project}, with commas between them");
        let field = cx.new(|cx| TextField::new(&text, label, window, cx));
        let name = project.to_owned();
        let events = cx.subscribe(&field, move |this, field, event, cx| match event {
            TextFieldEvent::Edited => {}
            TextFieldEvent::Confirmed => {
                let folders = folders(field.read(cx).text());
                this.change(Change::Hybrid(name.clone(), Some(folders)), cx);
            }
            TextFieldEvent::Cancelled => {
                this.projects.remove(&name);
                cx.notify();
            }
        });
        self.projects
            .insert(project.to_owned(), (field.clone(), events));
        field
    }

    /// Asks for a folder, and makes the change `then` says with it.
    fn pick(
        &mut self,
        prompt: &'static str,
        then: impl FnOnce(&Config, String) -> Change + 'static,
        cx: &mut Context<Self>,
    ) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(picked) = picked.await else { return };
            let _ = this.update(cx, |this, cx| match picked {
                Ok(paths) => {
                    if let (Some(path), Some(Ok(config))) =
                        (paths.and_then(|mut paths| paths.pop()), &this.config)
                    {
                        let path = written(&path, std::env::home_dir().as_deref());
                        let change = then(config, path);
                        this.change(change, cx);
                    }
                }
                Err(error) => {
                    this.problem = Some(format!("Could not ask for a folder: {error}").into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_file(&mut self, reveal: bool, cx: &mut Context<Self>) {
        self.work(
            cx,
            |paths| {
                let file = &paths.config_file;
                (config::make(file), file.to_owned())
            },
            move |this, (made, file), cx| match made {
                Ok(()) if reveal => cx.reveal_path(&file),
                Ok(()) => cx.open_with_system(&file),
                Err(error) => {
                    this.problem = Some(format!("{}: {error}", file.display()).into());
                    cx.notify();
                }
            },
        );
    }

    /// Whether the search finds what these words are about.
    fn finds(&self, words: &[&str]) -> bool {
        let words: Vec<_> = words.iter().map(|word| (*word).to_owned()).collect();
        show::finds(&self.filter, &words)
    }

    /// A setting: its name and what it does, and its control. `reset` is what
    /// brings the default back, when it is not the default.
    fn row(
        &self,
        title: &'static str,
        text: &str,
        reset: Option<Change>,
        control: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !self.finds(&[title, text]) {
            return None;
        }
        let colors = Colors::get(cx);
        let reset = reset.map(|change| {
            let label = format!("Reset {title} to its default");
            icon_button(
                SharedString::from(format!("reset-{title}")),
                Icon::Reset,
                label,
                colors,
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.change(change.clone(), cx);
            }))
        });
        let words = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap_0p5()
            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
            .child(about(text.to_owned(), colors).flex_none());
        Some(
            line().child(words).child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .children(reset)
                    .child(control),
            ),
        )
    }

    /// A row whose value goes by `steps`, each worth `unit`.
    fn stepped<S: DoubleEndedIterator<Item = u64> + Clone>(
        &self,
        (title, text): (&'static str, &'static str),
        (value, is_default): (String, bool),
        (steps, now): (S, u64),
        change: fn(Option<u64>) -> Change,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let press = |up: bool| {
            step(steps.clone(), now, up).map(|next| {
                cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                    this.change(change(Some(next)), cx);
                })
            })
        };
        let (less, more) = (press(false), press(true));
        let control = stepper(title, value, less, more, Colors::get(cx));
        self.row(
            title,
            text,
            (!is_default).then(|| change(None)),
            control,
            cx,
        )
    }

    fn machine(&self, config: &Config, cx: &mut Context<Self>) -> Vec<Div> {
        let (vm, default) = (&config.vm, Config::default().vm);
        let cpus = vm.cpus.map_or(self.host.cpus as u64, u64::from);
        // On Linux the containers share the computer, as any program does, and on Windows the
        // VM of WSL, whose size is not hideCore's to say.
        let linux = !OWN_VM;
        // As the daemon decides it: half of the machine's for a VM.
        let most = self.host.memory / if linux { 1 } else { 2 };
        let or_all = |value: String, is_default| match is_default {
            true if cfg!(windows) => "All".to_owned(),
            _ => value,
        };
        let memory = vm.memory.map_or(most, |size| size.0);
        let top = self.host.memory;
        let mut rows = vec![
            self.stepped(
                (
                    "Processors",
                    if cfg!(windows) {
                        "How much of them everything in it may use together. All that WSL has, \
                         unless you say less."
                    } else if linux {
                        "How much of them everything in it may use together. All, unless you \
                         say less."
                    } else {
                        "How many the Linux VM may use. All of this machine's, unless you say \
                         less."
                    },
                ),
                (
                    or_all(cpus.to_string(), vm.cpus.is_none()),
                    vm.cpus.is_none(),
                ),
                (1..=self.host.cpus as u64, cpus),
                |cpus| Change::Cpus(cpus.map(|cpus| cpus as u32)),
                cx,
            ),
            self.stepped(
                (
                    "Memory",
                    if cfg!(windows) {
                        "The most everything in it may hold together. All that WSL has, unless \
                         you say less."
                    } else if linux {
                        "The most everything in it may hold together. No limit, unless you say \
                         one."
                    } else {
                        "The most the VM may hold: a ceiling, not a reservation. Half of this \
                         machine's, unless you say otherwise."
                    },
                ),
                (
                    or_all(gib(memory), vm.memory.is_none()),
                    vm.memory.is_none(),
                ),
                (
                    MEMORY
                        .into_iter()
                        .map(|size| size * GIB)
                        .filter(move |size| *size <= top),
                    memory,
                ),
                |size| Change::Memory(size.map(ByteSize)),
                cx,
            ),
        ];
        // Nothing to choose where nobody could keep the engine to it.
        for (row, (title, name)) in rows
            .iter_mut()
            .zip([("Processors", "cpu"), ("Memory", "memory")])
        {
            if self.lacking.iter().any(|one| one == name) {
                let text = "All of this computer's. It gives your services no cgroup controller to \
                            limit that with.";
                *row = self.row(title, text, None, div(), cx);
            }
        }
        if !linux {
            rows.push(self.stepped(
                (
                    "Disk",
                    "How large the disk of Docker's data may grow, and that of Linux machines beside \
                     it. Each takes only the space it uses, and one that is larger already stays \
                     as it is.",
                ),
                (gib(vm.disk.0), vm.disk == default.disk),
                (DISK.into_iter().map(|size| size * GIB), vm.disk.0),
                |size| Change::Disk(size.map(ByteSize)),
                cx,
            ));
        }
        // Only Macs with Apple silicon have it.
        if self.host.mac.is_some() && self.host.arch == hidecore_platform::Arch::Arm64 {
            let on = vm.rosetta;
            let control = toggle("rosetta", "Rosetta", on, Colors::get(cx)).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.change(Change::Rosetta(on.then_some(false)), cx);
                },
            ));
            rows.push(self.row(
                "Rosetta",
                "Runs images made for Intel through Rosetta. Without it, hideCore emulates them, \
                 slower.",
                None,
                control,
                cx,
            ));
        }
        if cfg!(windows) {
            rows.push(self.disk_row(cx));
        }
        rows.into_iter().flatten().collect()
    }

    fn idle(&self, config: &Config, cx: &mut Context<Self>) -> Vec<Div> {
        let colors = Colors::get(cx);
        let (idle, default) = (&config.idle, Config::default().idle);
        let this = cx.weak_entity();
        let choose = move |policy: FreezePolicy, cx: &mut App| {
            let policy = (policy != FreezePolicy::NoContainers).then_some(policy);
            let _ = this.update(cx, |this, cx| this.change(Change::Freeze(policy), cx));
        };
        let what = match (idle.freeze, !OWN_VM) {
            (FreezePolicy::NoContainers, false) => {
                "Stops the VM when no container runs, and gives its memory back. The next use of \
                 Docker starts it."
            }
            (FreezePolicy::NoContainers, true) => {
                "Stops the engine when no container runs, and gives its memory back. The next \
                 use of Docker starts it."
            }
            (FreezePolicy::NoTraffic, false) => {
                "Stops the VM when no container runs. With containers that nothing talks to, it \
                 pauses: no CPU, their memory kept."
            }
            (FreezePolicy::NoTraffic, true) => {
                "Stops the engine when no container runs. With containers that nothing talks to, \
                 it pauses: no CPU, their memory kept."
            }
            (FreezePolicy::Never, false) => "Keeps the VM running, with its memory.",
            (FreezePolicy::Never, true) => "Keeps the engine running, with its memory.",
        };
        let after = idle.after.as_secs();
        [
            self.row(
                "When nothing uses it",
                what,
                None,
                segmented("When nothing uses it", &FREEZE, idle.freeze, choose, colors),
                cx,
            ),
            self.stepped(
                (
                    "Wait",
                    "How long Docker goes unused before that. Looking at this window does not \
                     count as use.",
                ),
                (minutes(idle.after), idle.after == default.after),
                (AFTER.into_iter().map(|minutes| minutes * 60), after),
                |after| Change::After(after.map(Duration::from_secs)),
                cx,
            ),
            self.sleep_row(cx),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn domains(&self, config: &Config, cx: &mut Context<Self>) -> Vec<Div> {
        const TITLE: &str = "Domains";
        let on = config.domains.enabled;
        let control = toggle("domains", TITLE, on, Colors::get(cx)).on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                this.change(Change::Domains(on.then_some(false)), cx);
            },
        ));
        let text = "Gives the pages of projects, containers and machines a name each, such as \
                    web.shop.hidecore.localhost, with no port to publish. Only this computer \
                    reaches them.";
        let row = self.row(TITLE, text, None, control, cx);
        let colors = Colors::get(cx);
        // Only for who set it up, in the file.
        let https = self.https.as_ref();
        let https = https.map(|https| match https {
            Https::On { .. } => "They answer over HTTPS too, with your certificate.".to_owned(),
            Https::Failed { why } => format!("Not over HTTPS: {why}"),
        });
        let https = https.filter(|_| row.is_some()).map(|text| {
            line().child(
                div()
                    .min_w_0()
                    .text_xs()
                    .text_color(colors.muted)
                    .child(text),
            )
        });
        row.into_iter().chain(https).collect()
    }

    /// For networks that open TLS on its way (ADR 0032).
    fn certificates_row(&self, config: &Config, cx: &mut Context<Self>) -> Vec<Div> {
        const TITLE: &str = "This computer's certificates";
        let colors = Colors::get(cx);
        let on = config.certificates.from_computer;
        let control = toggle("certificates", TITLE, on, colors).on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                this.change(Change::Certificates(on.then_some(false)), cx);
            },
        ));
        let text = "Trusts the ones that you or your company added here, when it gets images and \
                    builds them. Programs in containers keep to their own.";
        let row = self.row(TITLE, text, None, control, cx);
        let names = self.certificates.as_ref().and_then(show::trusted);
        let names = names.filter(|_| on && row.is_some()).map(|names| {
            line().child(
                div()
                    .min_w_0()
                    .text_xs()
                    .text_color(colors.muted)
                    .child(names),
            )
        });
        row.into_iter().chain(names).collect()
    }

    /// ADR 0040. On Windows there is no way for them yet.
    fn windows(&self, config: &Config, cx: &mut Context<Self>) -> Vec<Div> {
        const TITLE: &str = "Linux programs open windows here";
        const LIMITS: &str = "Also without limits";
        const TEXT: &str = if cfg!(target_os = "macos") {
            "Among your Mac's own. Those in machines, which have a switch each, and in containers \
             that are given /run/hidecore/windows. They can read the text you copied while one of \
             their windows is in front. While one is open, hideCore does not go to sleep."
        } else {
            "Those in machines, which have a switch each, and in containers that are given \
             /run/hidecore/windows."
        };
        if !WINDOWS {
            return Vec::new();
        }
        let colors = Colors::get(cx);
        let (on, all) = (config.desktop.windows, config.desktop.without_limits);
        let control = toggle("windows", TITLE, on, colors).on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                this.change(turn_windows(!on), cx);
            },
        ));
        let row = self.row(TITLE, TEXT, None, control, cx);
        let why = self.no_windows.as_ref().filter(|_| on && row.is_some());
        let why = why.map(|why| {
            line().child(
                div()
                    .min_w_0()
                    .text_xs()
                    .text_color(colors.muted)
                    .child(why.to_string()),
            )
        });
        // Only where it makes a difference, or was chosen. On a Mac it means nothing.
        let limits =
            (all && cfg!(target_os = "linux")) || self.no_windows == Some(NoWindows::NoLimits);
        let limits = (on && limits).then(|| {
            let control = toggle("windows-limits", LIMITS, all, colors).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.change(Change::DesktopWithoutLimits((!all).then_some(true)), cx);
                },
            ));
            let text = "For a desktop that cannot keep a program to its windows. There a program in \
                        a machine or container that has windows may also see your screen, and \
                        type as you.";
            self.row(LIMITS, text, None, control, cx)
        });
        row.into_iter().chain(why).chain(limits.flatten()).collect()
    }

    fn theme_row(&self, config: &Config, cx: &mut Context<Self>) -> Option<Div> {
        const TITLE: &str = "Theme";
        let choices = [
            (Appearance::System, "Match System"),
            (Appearance::Dark, "Dracula"),
            (Appearance::Light, "Alucard"),
        ];
        let this = cx.weak_entity();
        let choose = move |theme: Appearance, cx: &mut App| {
            let theme = (theme != Appearance::System).then_some(theme);
            let _ = this.update(cx, |this, cx| this.change(Change::Theme(theme), cx));
        };
        let chosen = config.app.theme;
        let control = segmented(TITLE, &choices, chosen, choose, Colors::get(cx));
        let text = "Dracula is the dark one and Alucard the light one.";
        self.row(TITLE, text, None, control, cx)
    }

    fn login_row(&self, config: &Config, cx: &mut Context<Self>) -> Option<Div> {
        const TITLE: &str = "Start at login";
        #[cfg(target_os = "linux")]
        if !hidecore_core::service::Manager::current().asks_about_login() {
            let text = match hidecore_core::service::Manager::current() {
                hidecore_core::service::Manager::OlderOxinit => {
                    "hideCore starts when you open it. To start with your session it needs \
                     oxinit 0.2.3 or newer."
                }
                _ => "This system decides that, by the services that it starts with your session.",
            };
            return self.row(TITLE, text, None, div(), cx);
        }
        let on = config.app.login;
        let control = toggle("login", TITLE, on, Colors::get(cx)).on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                this.change(Change::Login(on.then_some(false)), cx);
            },
        ));
        let text = "Docker is there from the start, and containers that ran before come back. \
                    Without it, hideCore starts when you open it.";
        self.row(TITLE, text, None, control, cx)
    }

    fn menu_bar_row(&self, config: &Config, cx: &mut Context<Self>) -> Vec<Div> {
        let (title, text) = if cfg!(target_os = "macos") {
            (
                "Show in the menu bar",
                "hideCore stays there when its window is closed. Without it, closing the \
                 window quits the app. The engine runs on either way.",
            )
        } else if cfg!(target_os = "linux") {
            (
                "Show in the tray",
                "hideCore stays there when its window is closed. Without it, or on a desktop \
                 that has no tray, closing the window quits the app. The engine runs on \
                 either way.",
            )
        } else {
            (
                "Show in the tray",
                "hideCore stays there when its window is closed, maybe behind the arrow beside the \
                 clock. Without it, closing the window quits the app. The engine runs on either \
                 way.",
            )
        };
        let on = config.app.menu_bar;
        let control = toggle("menu-bar", title, on, Colors::get(cx)).on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                this.change(Change::MenuBar(on.then_some(false)), cx);
            },
        ));
        self.row(title, text, None, control, cx)
            .into_iter()
            .collect()
    }

    fn notifications(&self, config: &Config, cx: &mut Context<Self>) -> Vec<Div> {
        let colors = Colors::get(cx);
        let now = &config.notifications;
        let switches = [
            (
                "containers",
                "Containers that end with an error",
                "Not one that you stopped, or that you follow in a terminal.",
                now.containers,
            ),
            (
                "disk",
                "The disk is nearly full",
                "Before Docker has to stand still for it.",
                now.disk,
            ),
            (
                "engine",
                "Docker stopped by itself",
                "Also when it could not start.",
                now.engine,
            ),
            (
                "updates",
                "A new version is ready",
                "Once for each version.",
                now.updates,
            ),
            (
                "tasks",
                "Long tasks are over",
                "Such as an image that was pulled or a machine that was made, after ten seconds \
                 or more.",
                now.tasks,
            ),
            (
                "sound",
                "Play a sound",
                "The system's own, with each notification.",
                now.sound,
            ),
        ];
        let mut rows: Vec<_> = switches
            .into_iter()
            .filter_map(|(name, title, text, on)| {
                let id = SharedString::from(format!("notifications-{name}"));
                let control = toggle(id, title, on, colors).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        // As it is without a word in the file.
                        this.change(Change::Notifications(name, on.then_some(false)), cx);
                    },
                ));
                self.row(title, text, None, control, cx)
            })
            .collect();
        let sound = now.sound;
        let test = button("test-notification", "Send Test Notification", colors)
            .on_click(move |_, _, cx| notifications::send_test(sound, cx));
        rows.extend(self.row(
            "Try it",
            "They come only while you look at something else; this one comes at once. If you see \
             none, allow hideCore's in the system's own settings.",
            None,
            test,
            cx,
        ));
        rows
    }

    fn new_versions(&self, config: &Config, cx: &mut Context<Self>) -> Vec<Div> {
        let colors = Colors::get(cx);
        let Some(version) = self.updates.read(cx).version() else {
            return Vec::new();
        };
        let on = config.updates.check;
        let control = toggle("check-updates", "Check for updates", on, colors).on_click(
            cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.change(Change::Updates(on.then_some(false)), cx);
            }),
        );
        let automatic = self.row(
            "Check for updates",
            "Asks GitHub every hour, and tells you. Nothing is downloaded or changed until you \
             say so.",
            None,
            control,
            cx,
        );
        let updates = self.updates.clone();
        let now = button("look-now", "Check Now", colors)
            .on_click(move |_, _, cx| updates.update(cx, Updates::look_now));
        let now = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .child(div().text_sm().child(version))
            .child(now);
        let about = self.row(
            "This version",
            "With its Docker, its Linux and its tools, which are updated together.",
            None,
            now,
            cx,
        );
        [automatic, about].into_iter().flatten().collect()
    }

    fn help(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let colors = Colors::get(cx);
        let all = button("show-acknowledgements", "Show", colors)
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.acknowledge(window, cx)));
        let acknowledgements = self.row(
            "Acknowledgements",
            "The programs and libraries hideCore is made with, and their licenses.",
            None,
            all,
            cx,
        );
        let show = button("show-welcome", "Show", colors)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::ShowWelcome), cx));
        let welcome = self.row(
            "Welcome page",
            "What hideCore said the first time, and copying images and volumes from another \
             engine.",
            None,
            show,
            cx,
        );
        let who = button("show-about", "Show", colors).on_click(|_, _, cx| crate::about::open(cx));
        let who = self.row(
            "About hideCore",
            "Its version, who makes it, and where to find and support it.",
            None,
            who,
            cx,
        );
        [welcome, self.logs_row(cx), acknowledgements, who]
            .into_iter()
            .flatten()
            .collect()
    }

    fn acknowledge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.new(Acknowledgements::new);
        // What was searched for led here: it says nothing about the programs.
        cx.emit(SettingsEvent::SearchFor("Search programs and licenses"));
        page.update(cx, |page, cx| page.focus(window, cx));
        let closed = cx.subscribe(&page, |this, _, _: &Closed, cx| {
            this.acknowledgements = None;
            cx.emit(SettingsEvent::SearchFor(SEARCH_HINT));
            cx.notify();
        });
        self.acknowledgements = Some((page, closed));
        cx.notify();
    }

    fn shells(&self, config: &Config, cx: &mut Context<Self>) -> Vec<Div> {
        const TITLE: &str = "Terminal";
        let colors = Colors::get(cx);
        let chosen = config.app.terminal.clone();
        let this = cx.weak_entity();
        // One that is chosen shows also when it is gone.
        let gone = chosen
            .iter()
            .filter(|chosen| !self.terminals.contains(chosen));
        let names = self.terminals.iter().chain(gone).cloned().map(Some);
        let choices: Vec<_> = std::iter::once(None)
            .chain(names)
            .map(|name| {
                let title = name.clone().unwrap_or_else(|| "Automatic".to_owned());
                (name, SharedString::from(title))
            })
            .collect();
        let choose = move |name: Option<String>, cx: &mut App| {
            let _ = this.update(cx, |this, cx| this.change(Change::Terminal(name), cx));
        };
        let text = if cfg!(target_os = "macos") {
            "Where the shell of a container or machine opens. Here are the terminals that open .command files; \
             Automatic is hideTerm when it is one of them, and otherwise the one macOS opens \
             those files with."
        } else {
            "Where the shell of a container or machine opens. Automatic is the one the system names, or the \
             first one found."
        };
        let control = segmented(TITLE, &choices, chosen, choose, colors);
        self.row(TITLE, text, None, control, cx)
            .into_iter()
            .collect()
    }

    fn shares(&self, config: &Config, cx: &mut Context<Self>) -> Vec<Div> {
        const TEXT: &str = if cfg!(windows) {
            "The folders containers can mount."
        } else {
            "The folders containers can mount, at the same paths."
        };
        let paths = &config.shares.paths;
        let words: Vec<_> = ["Shared folders", TEXT]
            .into_iter()
            .chain(paths.iter().map(String::as_str))
            .collect();
        if !self.finds(&words) {
            return Vec::new();
        }
        let colors = Colors::get(cx);
        let is_default = *paths == Config::default().shares.paths;
        let mut rows = vec![
            line().child(about(TEXT, colors)).child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .when(!is_default, |buttons| {
                        let label = "Reset the shared folders to the default";
                        buttons.child(
                            icon_button("reset-shares", Icon::Reset, label, colors).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.change(Change::Shares(None), cx);
                                }),
                            ),
                        )
                    })
                    .child(
                        button("add-share", "Add Folder…", colors).on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                let add = |config: &Config, path: String| {
                                    let mut paths = config.shares.paths.clone();
                                    paths.push(path);
                                    Change::Shares(Some(paths))
                                };
                                this.pick("Share", add, cx);
                            },
                        )),
                    ),
            ),
        ];
        rows.extend(paths.iter().map(|path| {
            let others: Vec<_> = paths.iter().filter(|one| *one != path).cloned().collect();
            let label = format!("Stop sharing {path}");
            line().py_1p5().child(path_text(path.clone())).child(
                icon_button(
                    SharedString::from(format!("unshare-{path}")),
                    Icon::Trash,
                    label,
                    colors,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.change(Change::Shares(Some(others.clone())), cx);
                })),
            )
        }));
        rows
    }

    /// What Linux machines see of this computer, and whether they sleep.
    fn machines(&self, config: &Config, cx: &mut Context<Self>) -> Vec<Div> {
        const TEXT: &str = if cfg!(target_os = "linux") {
            "The folders Linux machines see, at the same paths, unless one has its own. In one \
             they can write to, a program in a machine can change what runs on this computer, such \
             as your shell's settings. With a folder, a machine's user is you on this computer, \
             too: what breaks out of it can do what you can."
        } else if cfg!(windows) {
            "The folders Linux machines see, C:\\src at /mnt/c/src, unless one has its own. In one \
             they can write to, a program in a machine can change what runs on this computer, such \
             as your shell's settings."
        } else {
            "The folders Linux machines see, at the same paths, unless one has its own. In one \
             they can write to, a program in a machine can change what runs on this computer, such \
             as your shell's settings."
        };
        const SLEEP: &str = "Sleep when nobody uses them";
        let colors = Colors::get(cx);
        let on = config.machines.sleep;
        let control = toggle("machines-sleep", SLEEP, on, colors).on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                this.change(Change::MachineSleep(on.then_some(false)), cx);
            },
        ));
        let sleep = self.row(
            SLEEP,
            "A machine without an open shell, anything a shell left running or a port it listens \
             on stops after the time that Resources has under Wait. The next shell or ssh wakes it.",
            None,
            control,
            cx,
        );
        let mut rows: Vec<_> = sleep.into_iter().collect();
        let shares = &config.machines.shares;
        let words: Vec<_> = ["Linux machines", TEXT]
            .into_iter()
            .chain(shares.iter().map(String::as_str))
            .collect();
        if !self.finds(&words) {
            return rows;
        }
        let is_default = *shares == Config::default().machines.shares;
        let add = button("add-machine-share", "Add Folder…", colors).on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                let add = |config: &Config, path: String| {
                    let mut shares = config.machines.shares.clone();
                    if shares.iter().all(|share| Share::parse(share).path != path) {
                        shares.push(path);
                    }
                    Change::MachineShares(Some(shares))
                };
                this.pick("Add", add, cx);
            },
        ));
        let reset = (!is_default).then(|| {
            let label = "Reset the folders of machines to the default";
            icon_button("reset-machine-shares", Icon::Reset, label, colors).on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| this.change(Change::MachineShares(None), cx),
            ))
        });
        let buttons = div().flex().flex_none().items_center().gap_1();
        rows.push(
            line()
                .child(about(TEXT, colors))
                .child(buttons.children(reset).child(add)),
        );
        for (index, text) in shares.iter().enumerate() {
            let share = Share::parse(text);
            let (access, other) = if share.read_only {
                ("Only to read", share.path.clone())
            } else {
                ("Read and write", format!("{}:ro", share.path))
            };
            let mut turned = shares.clone();
            turned[index] = other;
            let mut without = shares.clone();
            without.remove(index);
            let turn = button(("machine-access", index), access, colors)
                .aria_label(format!("{}: {access}. Press to change", share.path))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.change(Change::MachineShares(Some(turned.clone())), cx);
                }));
            let label = format!("Take {} from machines", share.path);
            let gone = icon_button(("machine-unshare", index), Icon::Trash, label, colors)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.change(Change::MachineShares(Some(without.clone())), cx);
                }));
            let buttons = div().flex().flex_none().items_center().gap_1();
            rows.push(
                line()
                    .py_1p5()
                    .child(path_text(share.path))
                    .child(buttons.child(turn).child(gone)),
            );
        }
        rows
    }

    fn hybrid(&mut self, config: &Config, window: &mut Window, cx: &mut Context<Self>) -> Vec<Div> {
        const TEXT: &str = if !OWN_VM {
            "Generated folders of a project, such as node_modules or target, that containers keep \
             in hideCore's data, and not in the project. On this computer they look empty."
        } else {
            "Generated folders of a project, such as node_modules or target, that containers keep \
             on the VM's disk, at its speed. On this machine they look empty."
        };
        let projects = &config.hybrid.projects;
        let words: Vec<_> = ["Fast folders", "hybrid", TEXT]
            .into_iter()
            .chain(projects.keys().map(String::as_str))
            .collect();
        if !self.finds(&words) {
            return Vec::new();
        }
        let colors = Colors::get(cx);
        let mut rows = vec![line().child(about(TEXT, colors)).child(
            button("add-project", "Add Project…", colors).on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    let add = |config: &Config, project: String| {
                        let folders = config.hybrid.projects.get(&project).cloned();
                        let folders = folders.unwrap_or_else(|| vec!["node_modules".to_owned()]);
                        Change::Hybrid(project, Some(folders))
                    };
                    this.pick("Add", add, cx);
                },
            )),
        )];
        for (project, folders) in projects {
            let field = self.project_field(project, folders, window, cx);
            let gone = Change::Hybrid(project.clone(), None);
            rows.push(
                line()
                    .py_1p5()
                    .child(path_text(project.clone()))
                    .child(div().flex_1().min_w_0().child(field))
                    .child(
                        icon_button(
                            SharedString::from(format!("forget-{project}")),
                            Icon::Trash,
                            format!("Take {project} out"),
                            colors,
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| this.change(gone.clone(), cx),
                        )),
                    ),
            );
        }
        rows
    }

    fn file_row(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let Some(file) = self.paths.as_ref().map(|paths| &paths.config_file) else {
            return Vec::new();
        };
        if !self.finds(&["Configuration file", "config.toml", "editor"]) {
            return Vec::new();
        }
        let colors = Colors::get(cx);
        let path = written(file, std::env::home_dir().as_deref());
        let mut rows = vec![
            line().child(path_text(path)).child(
                div()
                    .flex()
                    .flex_none()
                    .gap_2()
                    .child(button("reveal-file", REVEAL, colors).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.open_file(true, cx)),
                    ))
                    .child(button("open-file", "Open", colors).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.open_file(false, cx)),
                    )),
            ),
        ];
        let config = self.config.as_ref().and_then(|config| config.as_ref().ok());
        if let Some(passed_over) = config.and_then(|config| config.passed_over.as_ref()) {
            rows.push(line().child(about(passed_over.to_string(), colors)));
        }
        rows
    }

    /// Says what stops, if anything does, and applies the changes once the user
    /// agrees.
    fn apply(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stops) = show::what_stops(self.store.read(cx).snapshot()) else {
            self.restart(cx);
            return;
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            "Restart hideCore to apply the changes?",
            Some(&format!(
                "This stops {stops}. Docker starts again the containers with a restart policy. \
                 Nothing in hideCore is deleted."
            )),
            &[PromptButton::ok("Apply"), PromptButton::cancel("Later")],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, Self::restart);
            }
        })
        .detach();
    }

    fn restart(&mut self, cx: &mut Context<Self>) {
        self.applying = Some(Start::Going);
        self.store.update(cx, Store::restart_daemon);
        cx.notify();
    }

    /// That the changes wait for a restart, while they do, and how that goes. At
    /// the foot, where it moves nothing from under the pointer.
    fn render_notice(
        &self,
        config: &Config,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let same = |applied: &Config| {
            // The app's own settings apply at once.
            Config {
                app: config.app.clone(),
                updates: config.updates.clone(),
                notifications: config.notifications.clone(),
                passed_over: config.passed_over.clone(),
                ..applied.clone()
            } == *config
        };
        let (text, tone, action) = match &self.applying {
            Some(Start::Going) => (
                "Applying the changes: hideCore is restarting.".to_owned(),
                Tone::Going(None),
                None,
            ),
            Some(Start::Failed(problem)) => (
                format!("hideCore could not restart: {}", problem.text),
                Tone::Failed,
                Some("Try Again"),
            ),
            _ if self.applied.as_ref().is_none_or(same) => {
                if !self.certificates.as_ref().is_some_and(|now| now.changed) {
                    return None;
                }
                (
                    "This computer's certificates have changed. hideCore restarts to take them."
                        .to_owned(),
                    Tone::News,
                    Some("Restart"),
                )
            }
            _ => (
                "hideCore restarts to apply the changes.".to_owned(),
                Tone::News,
                Some("Apply"),
            ),
        };
        // An app outside its bundle has nothing to restart hideCore with.
        let action = action.filter(|_| daemon::command().is_some());
        let colors = Colors::get(cx);
        let action = action.map(|action| {
            button("apply", action, colors)
                .on_click(cx.listener(Self::apply))
                .into_any_element()
        });
        let actions = action.into_iter().collect();
        Some(strip("notice", text, tone, actions, colors).px_6())
    }

    fn render_problem(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let colors = Colors::get(cx);
        self.problem.clone().map(|problem| {
            problem_bar(problem, colors).m_0().child(
                icon_button("dismiss", Icon::Close, "Dismiss", colors).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.problem = None;
                        cx.notify();
                    },
                )),
            )
        })
    }
}

/// Nothing in the file where it is as it would be anyway: on for Linux, and off for a Mac.
fn turn_windows(on: bool) -> Change {
    let usual = Config::default().desktop.windows;
    Change::DesktopWindows((on != usual).then_some(on))
}

/// While the file makes no sense, what it said `before` holds. An app that opened with such a
/// file has the item too, which says why nothing starts.
fn has_an_item(config: &Result<Config, String>, before: Option<bool>) -> bool {
    let of_file = config.as_ref().ok().map(|config| config.app.menu_bar);
    of_file
        .or(before)
        .unwrap_or_else(|| Config::default().app.menu_bar)
}

/// `5 min`, or `90 s` where the file has something finer.
fn minutes(duration: Duration) -> String {
    match duration.as_secs() {
        seconds if seconds.is_multiple_of(3600) => format!("{} h", seconds / 3600),
        seconds if seconds.is_multiple_of(60) => format!("{} min", seconds / 60),
        seconds => format!("{seconds} s"),
    }
}

fn gib(bytes: u64) -> String {
    // Half of a machine's memory is seldom a round number.
    if bytes >= GIB && !bytes.is_multiple_of(GIB) {
        return format!("{:.1} GiB", bytes as f64 / GIB as f64);
    }
    ByteSize(bytes).to_string()
}

fn line() -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .px_4()
        .py_3()
}

fn about(text: impl Into<SharedString>, colors: Colors) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .text_xs()
        .text_color(colors.muted)
        .child(text.into())
}

fn path_text(path: String) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_ellipsis_start()
        .font_family(crate::MONOSPACE)
        .text_xs()
        .child(path)
}

/// A title over its rows, in one card. Without the caption only a screen reader has it.
fn group(
    title: &'static str,
    rows: Vec<Div>,
    captioned: bool,
    colors: Colors,
) -> Option<AnyElement> {
    let last = rows.len().checked_sub(1)?;
    let rows = rows.into_iter().enumerate().map(|(index, row)| {
        row.when(index != last, |row| {
            row.border_b_1().border_color(colors.border.opacity(0.6))
        })
    });
    Some(
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(captioned.then(|| caption(title, colors)))
            .child(
                div()
                    .id(title)
                    .role(Role::Group)
                    .aria_label(title)
                    .rounded_lg()
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.card)
                    .children(rows),
            )
            .into_any_element(),
    )
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((page, _)) = &self.acknowledgements {
            return page.clone().into_any_element();
        }
        match self.over {
            Some(Over::Compact) => return self.compact.clone().into_any_element(),
            Some(Over::Kubernetes) => return self.kubernetes.clone().into_any_element(),
            None => {}
        }
        let colors = Colors::get(cx);
        let (notice, groups) = match self.config.clone() {
            None => (None, Vec::new()),
            Some(Ok(config)) => {
                let mut app: Vec<_> = self.theme_row(&config, cx).into_iter().collect();
                app.extend(self.login_row(&config, cx));
                app.extend(self.menu_bar_row(&config, cx));
                let mut network = self.domains(&config, cx);
                network.extend(self.certificates_row(&config, cx));
                let engine = if OWN_VM { "Linux VM" } else { "Engine" };
                let groups = [
                    (Part::General, "The app", app),
                    (Part::General, "Shells", self.shells(&config, cx)),
                    (Part::General, "Configuration file", self.file_row(cx)),
                    (Part::General, "Help", self.help(cx)),
                    (Part::Resources, engine, self.machine(&config, cx)),
                    (Part::Resources, "When idle", self.idle(&config, cx)),
                    (Part::Resources, "Serial ports", self.usb_rows(cx)),
                    (Part::Docker, "Docker", self.docker(cx)),
                    (Part::Network, "Network", network),
                    (Part::Folders, "Shared folders", self.shares(&config, cx)),
                    (
                        Part::Folders,
                        "Fast folders",
                        self.hybrid(&config, window, cx),
                    ),
                    (Part::Machines, "Linux machines", self.machines(&config, cx)),
                    (
                        Part::Machines,
                        "Windows of Linux programs",
                        self.windows(&config, cx),
                    ),
                    (Part::Kubernetes, "Kubernetes", self.kubernetes_rows(cx)),
                    (Part::Computers, "Other computers", self.computers(cx)),
                    (
                        Part::Notifications,
                        "Notifications",
                        self.notifications(&config, cx),
                    ),
                    (Part::Updates, "Updates", self.new_versions(&config, cx)),
                ];
                (
                    self.render_notice(&config, cx),
                    groups.into_iter().collect(),
                )
            }
            Some(Err(error)) => {
                let text = "hideCore cannot read its configuration file, and does not start until \
                            it can. It comes back here as soon as the file is right.";
                let wrong = vec![
                    line().child(about(text, colors)),
                    line().child(
                        div()
                            .min_w_0()
                            .font_family(crate::MONOSPACE)
                            .text_xs()
                            .text_color(colors.bad)
                            .child(error),
                    ),
                ];
                (
                    None,
                    vec![
                        (Part::General, "A mistake in the file", wrong),
                        (Part::General, "Configuration file", self.file_row(cx)),
                    ],
                )
            }
        };
        let read = self.config.is_some();
        // Nothing else can be set until the file is right.
        let wrong = matches!(self.config, Some(Err(_)));
        let searching = !self.filter.is_empty();
        let has = |part: &Part| {
            let mut groups = groups.iter();
            groups.any(|(of, _, rows)| of == part && !rows.is_empty())
        };
        let there: Vec<_> = Part::ALL.into_iter().filter(has).collect();
        // One that this system or this engine has not, or not any more.
        if read && !searching && !wrong && !there.contains(&self.part) {
            self.part = Part::default();
        }
        let part = self.part;
        let parts = (read && !wrong).then(|| self.render_parts(&there, cx));
        let groups: Vec<_> = groups
            .into_iter()
            .filter(|(of, ..)| searching || wrong || *of == part)
            .filter_map(|(_, title, rows)| {
                // What is at the head of the page already.
                let named = !searching && !wrong && title == part.title();
                group(title, rows, !named, colors)
            })
            .collect();
        let head = (read && !searching && !wrong).then(|| part.render_head(colors));
        let empty = read && groups.is_empty();
        let list = div()
            .flex()
            .flex_col()
            .gap_6()
            .p_6()
            .max_w(px(900.))
            .children(self.render_problem(cx))
            .children(head)
            .children(groups)
            .when(empty, |list| {
                list.child(engine::message(
                    "Nothing found",
                    "No setting matches the search.",
                    colors,
                ))
            });
        let list = scroll_bar::page("settings", "Settings", list).with(&self.scroll);
        let page = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(list)
            .children(notice);
        div()
            .size_full()
            .flex()
            .children(parts)
            .child(page)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_item_stays_while_the_file_makes_no_sense() {
        let of = |menu_bar| {
            let mut config = Config::default();
            config.app.menu_bar = menu_bar;
            Ok(config)
        };
        let wrong = Err("line 5".to_owned());
        assert!(has_an_item(&wrong, None));
        for wanted in [true, false] {
            assert_eq!(has_an_item(&of(wanted), Some(!wanted)), wanted);
            assert_eq!(has_an_item(&wrong, Some(wanted)), wanted);
        }
    }

    #[test]
    fn each_part_has_a_name_of_its_own() {
        let mut titles: Vec<_> = Part::ALL.iter().map(|part| part.title()).collect();
        // The engine's messages send people there.
        assert!(titles.contains(&"Shared folders"));
        titles.sort_unstable();
        titles.dedup();
        assert_eq!(titles.len(), Part::ALL.len());
    }

    #[test]
    fn windows_are_in_the_file_only_where_the_user_chose() {
        let linux = cfg!(target_os = "linux");
        let written = |on| match turn_windows(on) {
            Change::DesktopWindows(written) => written,
            other => panic!("{other:?}"),
        };
        assert_eq!(written(true), (!linux).then_some(true));
        assert_eq!(written(false), linux.then_some(false));
    }

    #[test]
    fn steps_go_to_the_next_one_from_anywhere() {
        let steps = || MEMORY.into_iter();
        assert_eq!(step(steps(), 8, true), Some(12));
        assert_eq!(step(steps(), 8, false), Some(6));
        // Half of 15 GiB, say.
        assert_eq!(step(steps(), 7, true), Some(8));
        assert_eq!(step(steps(), 7, false), Some(6));
        assert_eq!(step(steps(), 1, false), None);
        assert_eq!(step(steps(), 500, true), None);
    }

    #[test]
    fn folders_as_the_file_holds_them() {
        let home = Path::new("/Users/ana");
        let path = |path: &str| written(Path::new(path), Some(home));
        assert_eq!(path("/Users/ana"), "~");
        assert_eq!(path("/Users/anabel/x"), "/Users/anabel/x");
        assert_eq!(path("/Volumes/Work"), "/Volumes/Work");
        assert_eq!(
            Path::new(&path("/Users/ana/Git/shop")),
            Path::new("~").join("Git").join("shop")
        );
        assert_eq!(
            folders(" node_modules, a/b/ ,,a/b"),
            ["node_modules", "a/b"]
        );
        assert!(folders(" ").is_empty());
    }

    #[test]
    fn sizes_that_are_not_round() {
        assert_eq!(gib(8 * GIB), "8 GiB");
        assert_eq!(gib(1024 * GIB), "1 TiB");
        assert_eq!(gib(7 * GIB + GIB / 2), "7.5 GiB");
        assert_eq!(gib(512 << 20), "512 MiB");
        assert_eq!(minutes(Duration::from_secs(300)), "5 min");
        assert_eq!(minutes(Duration::from_secs(3600)), "1 h");
        assert_eq!(minutes(Duration::from_secs(90)), "90 s");
    }
}
