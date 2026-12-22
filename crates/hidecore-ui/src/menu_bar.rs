//! The item in macOS's menu bar. It stays while the window is away: closing
//! the window only hides the app, and takes it out of the Dock, so that what
//! goes on in it, such as a copy, goes on.

use std::collections::HashMap;
use std::sync::Arc;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{ActivationPolicy, AnyWindowHandle, App, Context, Entity, PromptLevel, Task};
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::shell::Place;
use hidecore_client::show;
use hidecore_core::model::EngineState;
use tray_icon::menu::{IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::daemon::{self, Start};
use crate::settings::Settings;
use crate::store::Store;
use crate::{OpenSettings, engine};

/// What a click asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Command {
    Open,
    Settings,
    Browse(String),
    Shell(String),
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
            let all = snapshot.containers.iter();
            all.filter(|container| container.state.is_up()).collect()
        }
        _ => Vec::new(),
    };
    let containers = match up.len() {
        0 => None,
        1 => Some("1 Container".to_owned()),
        many => Some(format!("{many} Containers")),
    };

    let (state, _) = engine::state(snapshot, start);
    let state = match &containers {
        Some(containers) => format!("{state}, {}", containers.to_lowercase()),
        None => state.to_owned(),
    };
    let mut entries = vec![
        Entry::Text(state),
        Entry::Separator,
        item("Open hideCore", Command::Open),
        item("Settings…", Command::Settings),
        Entry::Separator,
    ];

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
    if !up.is_empty() {
        entries.push(Entry::Separator);
    }

    let engine = match snapshot.engine {
        None if can_start && *start != Start::Going => Some(item("Start hideCore", Command::Start)),
        Some(EngineState::Stopped) => Some(item("Wake Up", Command::Wake)),
        Some(EngineState::Running | EngineState::Frozen) => Some(match containers {
            Some(containers) => item(&format!("Stop {containers} and Sleep"), Command::Sleep),
            None => item("Go to Sleep", Command::Sleep),
        }),
        _ => None,
    };
    if let Some(engine) = engine {
        entries.extend([engine, Entry::Separator]);
    }
    entries.push(item("Quit hideCore", Command::Quit));
    entries
}

/// The system's items for `entries`, and what each means, by its ID. An ID
/// tells its command: a menu that is open while a newer one takes its place
/// never means something else.
fn build(
    entries: &[Entry],
    commands: &mut HashMap<String, Command>,
) -> tray_icon::menu::Result<Vec<Box<dyn IsMenuItem>>> {
    let mut items: Vec<Box<dyn IsMenuItem>> = Vec::new();
    for entry in entries {
        items.push(match entry {
            Entry::Text(text) => Box::new(MenuItem::new(plain(text), false, None)),
            Entry::Item(title, command) => {
                let id = format!("{command:?}");
                commands.insert(id.clone(), command.clone());
                Box::new(MenuItem::with_id(id, plain(title), true, None))
            }
            Entry::Submenu(title, entries) => {
                let submenu = Submenu::new(plain(title), true);
                for item in build(entries, commands)? {
                    submenu.append(&*item)?;
                }
                Box::new(submenu)
            }
            Entry::Separator => Box::new(PredefinedMenuItem::separator()),
        });
    }
    Ok(items)
}

/// A title without a shortcut's mark, which `&` is.
fn plain(title: &str) -> String {
    title.replace('&', "&&")
}

pub struct MenuBar {
    store: Entity<Store>,
    window: AnyWindowHandle,
    /// With what its menu holds.
    item: Option<(TrayIcon, Vec<Entry>)>,
    commands: HashMap<String, Command>,
    _clicks: Task<()>,
}

impl MenuBar {
    /// It shows once `settings` say so.
    pub fn new(
        store: Entity<Store>,
        settings: &Entity<Settings>,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        // The system calls in the middle of anything: the click waits its turn.
        let (tell, mut clicks) = mpsc::unbounded();
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            let _ = tell.unbounded_send(event.id.0);
        })));
        let clicks = cx.spawn(async move |this, cx| {
            while let Some(id) = clicks.next().await {
                if this.update(cx, |this, cx| this.clicked(&id, cx)).is_err() {
                    return;
                }
            }
        });
        cx.observe(&store, |this, _, cx| this.refresh(cx)).detach();
        cx.observe(settings, |this, settings, cx| {
            if let Some(shown) = settings.read(cx).menu_bar() {
                this.set_shown(shown, cx);
            }
        })
        .detach();
        Self {
            store,
            window,
            item: None,
            commands: HashMap::new(),
            _clicks: clicks,
        }
    }

    /// Whether the app can be found again without its window.
    pub fn shows(&self) -> bool {
        self.item.is_some()
    }

    fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if shown == self.shows() {
            return;
        }
        self.item = None;
        if shown {
            match tray() {
                Ok(tray) => self.item = Some((tray, Vec::new())),
                Err(error) => log::error!("no item in the menu bar: {error}"),
            }
            self.refresh(cx);
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some((tray, shown)) = &mut self.item else {
            return;
        };
        let store = self.store.read(cx);
        let entries = entries(store.snapshot(), store.start(), daemon::command().is_some());
        if entries == *shown {
            return;
        }
        let mut commands = HashMap::new();
        let menu = Menu::new();
        let built = build(&entries, &mut commands)
            .and_then(|items| items.iter().try_for_each(|item| menu.append(&**item)));
        if let Err(error) = built {
            log::error!("the menu bar's menu: {error}");
            return;
        }
        tray.set_menu(Some(Box::new(menu)));
        *shown = entries;
        self.commands = commands;
    }

    fn clicked(&mut self, id: &str, cx: &mut Context<Self>) {
        // One of a menu that is gone, for something that is gone too.
        let Some(command) = self.commands.get(id).cloned() else {
            return;
        };
        match command {
            Command::Open => show_window(self.window, cx),
            Command::Settings => {
                show_window(self.window, cx);
                let _ = self.window.update(cx, |_, window, cx| {
                    window.dispatch_action(Box::new(OpenSettings), cx);
                });
            }
            Command::Browse(url) => cx.open_url(&url),
            Command::Shell(name) => self.act(Action::OpenShell(Place::Container(name)), cx),
            Command::Start => self.store.update(cx, Store::start_daemon),
            Command::Wake => self.act(Action::StartEngine, cx),
            Command::Sleep => self.act(Action::StopEngine, cx),
            Command::Quit => cx.quit(),
        }
    }

    /// Does it, and brings the window to say what went wrong.
    fn act(&self, action: Action, cx: &mut Context<Self>) {
        let done = self.store.read(cx).act(action);
        let window = self.window;
        cx.spawn(async move |_, cx| {
            let Err(error) = done.await else { return };
            let answer = cx.update(|cx| {
                show_window(window, cx);
                window.update(cx, |_, window, cx| {
                    let detail = error.to_string();
                    let title = "hideCore could not do that";
                    window.prompt(PromptLevel::Critical, title, Some(&detail), &["OK"], cx)
                })
            });
            if let Ok(answer) = answer {
                let _ = answer.await;
            }
        })
        .detach();
    }
}

fn tray() -> Result<TrayIcon, Box<dyn std::error::Error>> {
    let png = include_bytes!("../../../assets/icons/menu-bar.png");
    let icon = image::load_from_memory_with_format(png, image::ImageFormat::Png)?.into_rgba8();
    let (width, height) = icon.dimensions();
    let tray = TrayIconBuilder::new()
        // In the color that the bar has now.
        .with_icon_templated(Icon::from_rgba(icon.into_raw(), width, height)?)
        .with_tooltip("hideCore")
        .build()?;
    Ok(tray)
}

/// Takes the app off the screen and out of the Dock. Its window stays as it
/// is, to come back at once.
pub fn put_away(cx: &mut App) {
    cx.hide();
    cx.set_activation_policy(ActivationPolicy::Accessory);
}

pub fn show_window(window: AnyWindowHandle, cx: &mut App) {
    cx.set_activation_policy(ActivationPolicy::Regular);
    cx.activate(true);
    let _ = window.update(cx, |_, window, _| window.activate_window());
}

#[cfg(test)]
mod tests {
    use hidecore_client::model::{Container, ContainerState, Labels};

    use super::*;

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
}
