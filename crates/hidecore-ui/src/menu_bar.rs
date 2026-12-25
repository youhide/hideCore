//! The item in macOS's menu bar, and in the tray of Windows and of a Linux desktop that
//! has one. It stays while the window is away: closing the window only hides the app, so
//! that what goes on in it, such as a copy, goes on.
//!
//! What its menu holds and what a click does is here. How a system shows it is in
//! `system`: an `Item`, and how the app is put away there and comes back.

#[cfg(not(target_os = "macos"))]
mod away;
#[cfg(not(target_os = "linux"))]
mod menu;
#[cfg_attr(target_os = "macos", path = "menu_bar/macos.rs")]
#[cfg_attr(target_os = "linux", path = "menu_bar/linux.rs")]
#[cfg_attr(windows, path = "menu_bar/windows.rs")]
mod system;

mod icon;
mod watch;

use std::time::Instant;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{App, AppContext, Context, Entity, PromptLevel, Task};
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::shell::Place;
use hidecore_client::show;
use hidecore_core::computer::{Computer, Order};
use hidecore_core::machine::Machine;
use hidecore_core::model::EngineState;

use crate::daemon::{self, Start};
use crate::list::Verb;
use crate::settings::Settings;
use crate::store::{Store, WorkNews};
use crate::{OpenSettings, ShowSection, engine, motion, quit, shown};

#[cfg(windows)]
pub use away::wake;
#[cfg(not(target_os = "macos"))]
pub use away::{Early, put_away, show_window, without_a_window};
#[cfg(target_os = "macos")]
pub use system::{put_away, show_window};

use icon::{Frame, Mood, Player};
use watch::Watch;

/// What the system's item tells.
enum Told {
    Clicked(Command),
    /// Whether anybody shows it: on Linux a tray comes and goes.
    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    Shows(bool),
}

/// What a click asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Command {
    Open,
    /// Opens the window where it says why the engine could not start.
    Why,
    Settings,
    Browse(String),
    /// In a container.
    Shell(String),
    MachineShell(String),
    StartMachine(String),
    StopMachine(String),
    /// Of a whole computer, which is started for it.
    ShowScreen(String),
    TurnOff(String),
    Start,
    Wake,
    Sleep,
    Quit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
    /// Only to be read.
    Text(String),
    Item(String, Command),
    Submenu(String, Vec<Entry>),
    Separator,
}

/// What the menu holds. `can_start` for an app that can start the daemon.
fn entries(snapshot: &Snapshot, start: &Start, can_start: bool) -> Vec<Entry> {
    let item = |title: &str, command| Entry::Item(title.to_owned(), command);
    let up: Vec<_> = match snapshot.engine {
        // The lists stay as last seen: nothing runs in a VM that does not.
        Some(EngineState::Running | EngineState::Frozen) => {
            let all = snapshot.own();
            all.filter(|container| container.state.is_up()).collect()
        }
        _ => Vec::new(),
    };
    // Without a daemon nothing can be done with them.
    let machines = snapshot.engine.map_or(&[][..], |_| &snapshot.machines);
    let computers = snapshot.engine.map_or(&[][..], |_| &snapshot.computers);
    let machines_up = machines.iter().filter(|machine| machine.running).count();
    let kinds = [
        (up.len(), "Container"),
        (show::pods_up(snapshot), "Pod"),
        (machines_up, "Machine"),
    ];
    let runs: Vec<_> = kinds
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, what)| match count {
            1 => format!("1 {what}"),
            _ => format!("{count} {what}s"),
        })
        .collect();

    let (state, _) = engine::state(snapshot, start);
    let state = std::iter::once(state.to_owned())
        .chain(runs.iter().map(|runs| runs.to_lowercase()))
        .collect::<Vec<_>>()
        .join(", ");
    let mut entries = vec![Entry::Text(state)];
    if let (None, Start::Failed(problem)) = (snapshot.engine, start) {
        entries.push(item(&problem.in_short(), Command::Why));
    }
    entries.extend([
        Entry::Separator,
        item("Open hideCore", Command::Open),
        item("Settings…", Command::Settings),
        Entry::Separator,
    ]);

    let pages: Vec<_> = up
        .iter()
        .filter_map(|container| {
            let url = show::address(container, snapshot)?;
            Some(item(&container.name, Command::Browse(url)))
        })
        .collect();
    let shells: Vec<_> = up
        .iter()
        .map(|container| item(&container.name, Command::Shell(container.name.clone())))
        .collect();
    let lists = [("Open in Browser", pages), ("Open Shell", shells)];
    for (title, list) in lists {
        if !list.is_empty() {
            entries.push(Entry::Submenu(title.to_owned(), list));
        }
    }
    if !machines.is_empty() || !computers.is_empty() {
        let machines = machines.iter().map(|one| machine(one, snapshot));
        let machines = machines.chain(computers.iter().map(computer)).collect();
        entries.push(Entry::Submenu("Machines".to_owned(), machines));
    }
    if entries.last() != Some(&Entry::Separator) {
        entries.push(Entry::Separator);
    }

    let engine = match snapshot.engine {
        None if can_start && *start != Start::Going => Some(item("Start hideCore", Command::Start)),
        Some(EngineState::Stopped) => Some(item("Wake Up", Command::Wake)),
        // What stops with it is said before the click.
        Some(EngineState::Running | EngineState::Frozen) => Some(match &*runs {
            [] => item("Go to Sleep", Command::Sleep),
            [one] => item(&format!("Stop {one} and Sleep"), Command::Sleep),
            more => item(
                &format!("Stop {}, and Sleep", more.join(", ")),
                Command::Sleep,
            ),
        }),
        _ => None,
    };
    if let Some(engine) = engine {
        entries.extend([engine, Entry::Separator]);
    }
    entries.push(item("Quit hideCore", Command::Quit));
    entries
}

/// A machine, and what can be done with it as it is now.
fn machine(machine: &Machine, snapshot: &Snapshot) -> Entry {
    let name = &machine.name;
    let item = |title: &str, command| Entry::Item(title.to_owned(), command);
    let (state, _) = show::machine_state(machine);
    let mut entries = vec![Entry::Text(state.to_owned()), Entry::Separator];
    if let Some(url) = show::machine_address(machine, snapshot) {
        entries.push(item("Open in Browser", Command::Browse(url)));
    }
    // It starts one that does not run.
    entries.push(item("Open Shell", Command::MachineShell(name.clone())));
    entries.push(if machine.running {
        item("Stop", Command::StopMachine(name.clone()))
    } else {
        item("Start", Command::StartMachine(name.clone()))
    });
    Entry::Submenu(name.clone(), entries)
}

/// A whole computer. It does not end with the engine, so the engine's line leaves it out.
fn computer(computer: &Computer) -> Entry {
    let name = &computer.name;
    let item = |title: &str, command| Entry::Item(title.to_owned(), command);
    let (state, _) = show::computer_state(computer);
    let mut entries = vec![Entry::Text(state.to_owned()), Entry::Separator];
    let verbs = crate::computer::verbs(computer);
    let titled = [
        (Verb::Start, "Start", Command::ShowScreen(name.clone())),
        (
            Verb::Screen,
            "Open Its Screen",
            Command::ShowScreen(name.clone()),
        ),
        (Verb::Stop, "Turn Off", Command::TurnOff(name.clone())),
    ];
    let titled = titled.into_iter().filter(|(verb, ..)| verbs.contains(verb));
    entries.extend(titled.map(|(_, title, command)| item(title, command)));
    Entry::Submenu(name.clone(), entries)
}

pub struct MenuBar {
    store: Entity<Store>,
    /// With what its menu holds.
    item: Option<(system::Item, Vec<Entry>)>,
    /// Whether the user can see it.
    shows: bool,
    player: Player,
    watch: Watch,
    /// While the icon moves.
    moving: Option<Task<()>>,
    tell: mpsc::UnboundedSender<Told>,
    _told: Task<()>,
}

impl MenuBar {
    /// It shows once `settings` say so.
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        // The system calls in the middle of anything: the click waits its turn.
        let (tell, mut told) = mpsc::unbounded();
        let told = cx.spawn(async move |this, cx| {
            while let Some(told) = told.next().await {
                let heard = this.update(cx, |this, cx| match told {
                    Told::Clicked(command) => this.clicked(command, cx),
                    Told::Shows(shows) => this.now_shows(shows, cx),
                });
                if heard.is_err() {
                    return;
                }
            }
        });
        cx.observe(&store, |this, _, cx| this.refresh(cx)).detach();
        cx.observe_global::<motion::Changed>(|this, cx| {
            if this.item.is_some() {
                this.follow_the_engine(cx);
            }
        })
        .detach();
        cx.subscribe(&store, |this, _, _: &WorkNews, cx| {
            if this.item.is_some() {
                this.follow_the_engine(cx);
            }
        })
        .detach();
        Self {
            store,
            item: None,
            shows: false,
            player: Player::new(Mood::Asleep),
            watch: Watch::default(),
            moving: None,
            tell,
            _told: told,
        }
    }

    /// Has the item come and go as the settings say.
    pub fn follow(settings: &Entity<Settings>, cx: &mut Context<Self>) {
        cx.observe(settings, |this, settings, cx| {
            if let Some(wanted) = settings.read(cx).menu_bar() {
                this.set_wanted(wanted, cx);
            }
        })
        .detach();
    }

    /// Whether the app can be found again without its window.
    pub fn shows(&self) -> bool {
        self.shows
    }

    fn set_wanted(&mut self, wanted: bool, cx: &mut Context<Self>) {
        if wanted == self.item.is_some() {
            return;
        }
        (self.item, self.moving) = (None, None);
        if wanted {
            match system::Item::new(self.tell.clone(), cx) {
                Ok(item) => {
                    // On Linux it says so once somebody shows it.
                    self.shows = !cfg!(target_os = "linux");
                    self.item = Some((item, Vec::new()));
                    // As things are, with nothing told of how they came to be.
                    self.player = Player::new(self.mood(cx));
                    self.draw(self.player.rest());
                }
                Err(error) => log::error!("no item in the menu bar: {error}"),
            }
            self.refresh(cx);
        } else {
            self.now_shows(false, cx);
        }
    }

    fn now_shows(&mut self, shows: bool, cx: &mut Context<Self>) {
        // Word of one that the settings took away meanwhile.
        self.shows = shows && self.item.is_some();
        #[cfg(not(target_os = "macos"))]
        if !self.shows && away::is_early(cx) {
            // The user has not opened anything, so nothing opens by itself.
            return cx.quit();
        }
        if !self.shows && shown::window(cx).is_none() {
            // Nobody could find the app again.
            show_window(cx);
        }
    }

    fn mood(&self, cx: &App) -> Mood {
        let store = self.store.read(cx);
        watch::mood(store.snapshot(), store.start(), store.is_busy(cx))
    }

    /// Has the icon tell what there is to tell.
    fn follow_the_engine(&mut self, cx: &mut Context<Self>) {
        let mood = self.mood(cx);
        motion::look(cx);
        self.player.set(mood, cx.reduce_motion());
        let snapshot = self.store.read(cx).snapshot();
        if let Some(event) = self.watch.look(snapshot, Instant::now()) {
            self.player.tell(event);
        }
        if self.moving.is_some() || !self.step() {
            return;
        }
        // Only for as long as something moves.
        self.moving = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(icon::STEP).await;
                let step = this.update(cx, |this, cx| {
                    motion::look(cx);
                    this.step()
                });
                match step {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(_) => return,
                }
            }
            let _ = this.update(cx, |this, _| this.moving = None);
        }));
    }

    /// Shows the next frame, if there is one.
    fn step(&mut self) -> bool {
        let next = self.player.next();
        if let Some(frame) = next {
            self.draw(frame);
        }
        next.is_some()
    }

    fn draw(&mut self, frame: Frame) {
        if let Some((item, _)) = &mut self.item
            && let Err(error) = item.draw(frame)
        {
            log::error!("the icon in the menu bar: {error}");
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.item.is_none() {
            // What went on without it is no news later.
            self.watch = Watch::default();
            return;
        }
        self.follow_the_engine(cx);
        let Some((item, shown)) = &mut self.item else {
            return;
        };
        let store = self.store.read(cx);
        let entries = entries(store.snapshot(), store.start(), daemon::command().is_some());
        if entries == *shown {
            return;
        }
        match item.set(&entries) {
            Ok(()) => *shown = entries,
            Err(error) => log::error!("the menu bar's menu: {error}"),
        }
    }

    fn clicked(&mut self, command: Command, cx: &mut Context<Self>) {
        match command {
            Command::Open => show_window(cx),
            Command::Why => {
                show_window(cx);
                // The first of them, as any with a list, has it in the list's place.
                shown::in_window(cx, |window, cx| {
                    window.dispatch_action(Box::new(ShowSection(0)), cx);
                });
            }
            Command::Settings => {
                show_window(cx);
                shown::in_window(cx, |window, cx| {
                    window.dispatch_action(Box::new(OpenSettings), cx);
                });
            }
            Command::Browse(url) => cx.open_url(&url),
            Command::Shell(name) => self.act(Action::OpenShell(Place::Container(name)), cx),
            Command::MachineShell(name) => {
                self.act(Action::OpenShell(Place::Machine(name)), cx);
            }
            Command::StartMachine(name) => self.act(Action::StartMachine(name), cx),
            Command::StopMachine(name) => self.act(Action::StopMachine(name), cx),
            Command::ShowScreen(name) => self.act(Action::OrderComputer(name, Order::Show), cx),
            Command::TurnOff(name) => self.act(Action::OrderComputer(name, Order::TurnOff), cx),
            Command::Start => self.store.update(cx, Store::start_daemon),
            Command::Wake => self.act(Action::StartEngine, cx),
            Command::Sleep => self.act(Action::StopEngine, cx),
            Command::Quit => quit::quit(cx),
        }
    }

    /// Does it, and brings the window to say what went wrong.
    fn act(&self, action: Action, cx: &mut Context<Self>) {
        let done = self.store.read(cx).act(action);
        cx.spawn(async move |_, cx| {
            let Err(error) = done.await else { return };
            cx.update(|cx| tell_of(&error.to_string(), cx));
        })
        .detach();
    }
}

/// Brings the window, to say what went wrong.
fn tell_of(error: &str, cx: &mut App) {
    show_window(cx);
    let detail = error.to_owned();
    shown::in_window(cx, move |window, cx| {
        let title = "hideCore could not do that";
        let answer = window.prompt(PromptLevel::Critical, title, Some(&detail), &["OK"], cx);
        cx.background_spawn(async move {
            let _ = answer.await;
        })
        .detach();
    });
}

#[cfg(test)]
mod tests {
    use hidecore_client::model::{Container, ContainerState, Labels};
    use hidecore_core::config::Wrong;

    use std::sync::Arc;

    use super::*;
    use crate::daemon::Problem;

    fn snapshot(engine: Option<EngineState>, up: &[&str]) -> Snapshot {
        let container = |name: &str, state| Container {
            id: format!("id-{name}"),
            name: name.to_owned(),
            image: String::new(),
            image_id: String::new(),
            state,
            exit_code: None,
            health: None,
            created: 0,
            ports: Vec::new(),
            volumes: Vec::new(),
            networks: Vec::new(),
            labels: Labels::new(),
        };
        let mut containers: Vec<_> = up
            .iter()
            .map(|name| container(name, ContainerState::Running))
            .collect();
        containers.push(container("ended", ContainerState::Exited));
        Snapshot {
            engine,
            containers: Arc::new(containers),
            ..Snapshot::default()
        }
    }

    fn engine_item(entries: &[Entry]) -> Option<(&str, &Command)> {
        entries.iter().find_map(|entry| match entry {
            Entry::Item(title, command @ (Command::Start | Command::Wake | Command::Sleep)) => {
                Some((title.as_str(), command))
            }
            _ => None,
        })
    }

    #[test]
    fn it_offers_what_the_engine_can_do_now() {
        let of = |snapshot: &Snapshot, start: Start, can| entries(snapshot, &start, can);
        let missing = snapshot(None, &[]);
        let shown = of(&missing, Start::NotAsked, true);
        assert_eq!(
            engine_item(&shown),
            Some(("Start hideCore", &Command::Start))
        );
        assert_eq!(engine_item(&of(&missing, Start::Going, true)), None);
        assert_eq!(engine_item(&of(&missing, Start::NotAsked, false)), None);

        let empty = snapshot(Some(EngineState::Running), &[]);
        let shown = of(&empty, Start::NotAsked, true);
        assert_eq!(engine_item(&shown), Some(("Go to Sleep", &Command::Sleep)));
        assert!(
            !shown
                .iter()
                .any(|entry| matches!(entry, Entry::Submenu(..)))
        );

        // What stops with it is said before the click.
        let busy = snapshot(Some(EngineState::Running), &["db", "web"]);
        let shown = of(&busy, Start::NotAsked, true);
        assert_eq!(shown[0], Entry::Text("Running, 2 containers".into()));
        assert_eq!(
            engine_item(&shown),
            Some(("Stop 2 Containers and Sleep", &Command::Sleep))
        );
        let shells = Entry::Submenu(
            "Open Shell".into(),
            ["db", "web"]
                .map(|name| Entry::Item(name.into(), Command::Shell(name.into())))
                .into(),
        );
        assert!(shown.contains(&shells));

        // Asleep, the containers last seen do not run.
        let asleep = snapshot(Some(EngineState::Stopped), &["db"]);
        let shown = of(&asleep, Start::NotAsked, true);
        assert_eq!(engine_item(&shown), Some(("Wake Up", &Command::Wake)));
        assert!(
            !shown
                .iter()
                .any(|entry| matches!(entry, Entry::Submenu(..)))
        );
    }

    #[test]
    fn it_says_in_short_why_it_could_not_start() {
        let failed = Start::Failed(Problem {
            text: "/home/me/config.toml, line 5 (`fast = true`): unknown field".into(),
            settings: Some(Wrong {
                path: "/home/me/config.toml".into(),
                line: Some((5, "fast = true".into())),
                problem: "unknown field".into(),
            }),
        });
        let shown = entries(&snapshot(None, &[]), &failed, true);
        assert_eq!(
            shown[..3],
            [
                Entry::Text("Could not start".into()),
                Entry::Item("config.toml, line 5".into(), Command::Why),
                Entry::Separator,
            ]
        );
        // One that did not restart goes on as it was.
        let runs = snapshot(Some(EngineState::Running), &[]);
        let shown = entries(&runs, &failed, true);
        assert_eq!(
            shown[..2],
            [Entry::Text("Running".into()), Entry::Separator]
        );
    }

    #[test]
    fn it_has_every_machine() {
        let machine = |name: &str, running, rest: &str, ports| -> Machine {
            serde_json::from_value(serde_json::json!({
                "name": name, "distro": "ubuntu", "release": "26.04", "running": running,
                "rest": rest, "ports": ports,
            }))
            .unwrap()
        };
        let page = serde_json::json!([{ "port": 3000, "protocol": "tcp", "taken": false }]);
        let none = serde_json::json!([]);
        let mut now = Snapshot {
            machines: Arc::new(vec![
                machine("dev", true, "off", page),
                machine("ubuntu", false, "asleep", none),
            ]),
            domains: Some(80),
            ..snapshot(Some(EngineState::Running), &["db", "web"])
        };
        let shown = entries(&now, &Start::NotAsked, true);
        assert_eq!(
            shown[0],
            Entry::Text("Running, 2 containers, 1 machine".into())
        );
        let title = "Stop 2 Containers, 1 Machine, and Sleep";
        assert_eq!(engine_item(&shown), Some((title, &Command::Sleep)));
        let item = |title: &str, command| Entry::Item(title.into(), command);
        let dev = vec![
            Entry::Text("Running".into()),
            Entry::Separator,
            item(
                "Open in Browser",
                Command::Browse("http://dev.hidecore.localhost".into()),
            ),
            item("Open Shell", Command::MachineShell("dev".into())),
            item("Stop", Command::StopMachine("dev".into())),
        ];
        let ubuntu = vec![
            Entry::Text("Asleep".into()),
            Entry::Separator,
            item("Open Shell", Command::MachineShell("ubuntu".into())),
            item("Start", Command::StartMachine("ubuntu".into())),
        ];
        let machines = Entry::Submenu(
            "Machines".into(),
            vec![
                Entry::Submenu("dev".into(), dev),
                Entry::Submenu("ubuntu".into(), ubuntu),
            ],
        );
        assert!(shown.contains(&machines), "{shown:?}");

        // They can be started while the VM sleeps, and not without a daemon.
        now.engine = Some(EngineState::Stopped);
        let has_machines = |now: &Snapshot| {
            let shown = entries(now, &Start::NotAsked, true);
            let mut titles = shown.iter().filter_map(|entry| match entry {
                Entry::Submenu(title, _) => Some(title.clone()),
                _ => None,
            });
            titles.any(|title| title == "Machines")
        };
        assert!(has_machines(&now));
        now.engine = None;
        assert!(!has_machines(&now));
    }
}
