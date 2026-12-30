//! The hideCore app.

// Opened from Explorer, it needs no console window behind it.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod about;
mod acknowledgements;
mod activity;
mod asked;
#[cfg(not(target_os = "macos"))]
mod at_login;
mod builds;
mod choices;
mod chosen;
mod chrome;
mod computer;
mod container;
mod containers;
mod daemon;
mod devices;
mod engine;
mod engines;
mod extra;
mod files;
#[cfg(target_os = "linux")]
mod fonts;
mod form;
mod icons;
mod images;
#[cfg(not(target_os = "macos"))]
mod instance;
mod layout;
mod list;
mod machine;
mod machines;
mod menu;
mod menu_bar;
mod motion;
mod networks;
mod new_container;
mod new_machine;
mod new_network;
mod new_project;
mod new_volume;
mod notifications;
mod pane;
mod placement;
mod pods;
mod project_forms;
mod projects;
mod prompt;
mod quit;
mod remembered;
mod rename;
mod scroll_bar;
mod services;
mod settings;
mod shown;
mod sidebar;
mod snapshots;
mod steps;
mod store;
mod table;
mod text_field;
mod theme;
#[cfg(test)]
mod trial;
mod unused;
mod updates;
mod volume_snapshots;
mod volumes;
mod welcome;
mod widgets;
mod window;
mod work;

use std::sync::{Arc, OnceLock};

use gpui::{App, KeyBinding, Menu, MenuItem, OsAction, Window, actions};
use gpui_platform::application;
use image::RgbaImage;

const APP_ID: &str = "io.github.youhide.hidecore";
const ICON_PNG: &[u8] = include_bytes!("../../../assets/icons/hidecore.png");

/// The system's own font for code.
const MONOSPACE: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else if cfg!(target_os = "windows") {
    "Consolas"
} else {
    "DejaVu Sans Mono"
};

actions!(
    hidecore,
    [
        About,
        CheckForUpdates,
        CloseWindow,
        Copy,
        Cut,
        FocusNext,
        FocusPrevious,
        Hide,
        HideOthers,
        Minimize,
        Quit,
        OpenGuide,
        OpenSettings,
        Paste,
        Redo,
        Search,
        SelectAll,
        ShowAll,
        ShowWelcome,
        ToggleSidebar,
        Undo,
        Zoom,
    ]
);

/// Shows a section, by its place in the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, gpui::Action)]
#[action(namespace = hidecore, no_json)]
struct ShowSection(usize);

const GUIDE: &str = "https://hidecore.app/guide/";

/// A shortcut with Command on macOS, and with Control elsewhere.
macro_rules! command {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}

/// The sections', in the sidebar's order.
const SECTION_KEYS: [&str; 9] = [
    command!("1"),
    command!("2"),
    command!("3"),
    command!("4"),
    command!("5"),
    command!("6"),
    command!("7"),
    command!("8"),
    command!("9"),
];

/// Where there is none, as over ssh, GPUI would go on without a window, and nobody
/// would know.
#[cfg(target_os = "linux")]
fn has_a_screen() -> bool {
    ["WAYLAND_DISPLAY", "DISPLAY"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

fn main() {
    // For what `ssh` asks it runs this program, and that is no app.
    hidecore_client::remote::help();
    env_logger::init();
    #[cfg(target_os = "linux")]
    if std::env::args().any(|arg| arg == hidecore_core::autostart::LEAVE) {
        // An error is that there is none.
        let _ = instance::leave();
        return;
    }
    #[cfg(target_os = "linux")]
    if !has_a_screen() {
        let command = daemon::command().unwrap_or_else(|| "hidecore".into());
        eprintln!(
            "hideCore's window needs a desktop, and there is none here. Without the window: {} start",
            command.display()
        );
        std::process::exit(1);
    }
    let at_login = std::env::args().any(|arg| arg == hidecore_core::autostart::AT_LOGIN);
    #[cfg(not(target_os = "macos"))]
    if at_login && !at_login::is_wanted() {
        return;
    }
    // An app by itself is somebody's work on it, beside the one they use.
    #[cfg(not(target_os = "macos"))]
    let is_the_users = daemon::command().is_some();
    #[cfg(not(target_os = "macos"))]
    let instance = match is_the_users.then(|| instance::find(at_login)) {
        Some(Ok(instance::Found::Another)) => return,
        Some(Ok(instance::Found::Nobody(instance))) => Some(instance),
        Some(Err(error)) => {
            log::warn!("cannot tell whether hideCore is open already: {error}");
            None
        }
        None => None,
    };
    let application = application().with_assets(icons::Assets);
    // Without its window it may be in the tray.
    #[cfg(not(target_os = "macos"))]
    let application = application.with_quit_mode(gpui::QuitMode::Explicit);
    // Opened again, from the Finder or the Dock, while its window is away.
    #[cfg(target_os = "macos")]
    application.on_reopen(menu_bar::show_window);
    application.run(move |cx: &mut App| {
        #[cfg(target_os = "linux")]
        fonts::lend(cx);
        motion::follow(cx);
        cx.bind_keys([
            KeyBinding::new("tab", FocusNext, None),
            KeyBinding::new("shift-tab", FocusPrevious, None),
            KeyBinding::new(command!("f"), Search, None),
            KeyBinding::new(command!(","), OpenSettings, None),
            KeyBinding::new(command!("w"), CloseWindow, None),
            KeyBinding::new(command!("q"), Quit, None),
        ]);
        let sections = SECTION_KEYS.into_iter().enumerate();
        cx.bind_keys(sections.map(|(at, key)| KeyBinding::new(key, ShowSection(at), None)));
        #[cfg(target_os = "macos")]
        cx.bind_keys([
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("alt-cmd-h", HideOthers, None),
            KeyBinding::new("cmd-m", Minimize, None),
            KeyBinding::new("ctrl-cmd-s", ToggleSidebar, None),
        ]);
        #[cfg(not(target_os = "macos"))]
        cx.bind_keys([KeyBinding::new("ctrl-b", ToggleSidebar, None)]);
        text_field::bind_keys(cx);
        menu::bind_keys(cx);
        list::bind_keys(cx);
        cx.on_action(|_: &About, cx| about::open(cx));
        // While another window is in front.
        cx.on_action(|action: &CheckForUpdates, cx| window::hand_over(action, cx));
        cx.on_action(|action: &OpenSettings, cx| window::hand_over(action, cx));
        cx.on_action(|action: &Search, cx| window::hand_over(action, cx));
        cx.on_action(|action: &ShowWelcome, cx| window::hand_over(action, cx));
        cx.on_action(|action: &ShowSection, cx| window::hand_over(action, cx));
        cx.on_action(|action: &ToggleSidebar, cx| window::hand_over(action, cx));
        cx.on_action(|_: &OpenGuide, cx| cx.open_url(GUIDE));
        cx.on_action(|_: &Minimize, cx| in_front(cx, |window| window.minimize_window()));
        cx.on_action(|_: &Zoom, cx| in_front(cx, |window| window.zoom_window()));
        cx.on_action(|_: &Quit, cx| quit::quit(cx));
        cx.on_action(|_: &Hide, cx| cx.hide());
        cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
        cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
        prompt::init(cx);
        remembered::init(cx);
        notifications::init(cx);
        theme::init(cx);
        // Opened so when the user logs in (ADR 0035). No window can be hidden on Linux
        // and Windows: there is none until it is asked for.
        #[cfg(not(target_os = "macos"))]
        if at_login {
            menu_bar::without_a_window(cx);
        } else {
            window::open(None, true, cx);
        }
        #[cfg(target_os = "macos")]
        window::open(None, !at_login, cx);
        #[cfg(not(target_os = "macos"))]
        if let Some(instance) = instance {
            instance.listen(cx);
        }
        if at_login {
            #[cfg(target_os = "macos")]
            menu_bar::put_away(cx);
        } else {
            cx.activate(true);
        }
    });
}

/// Does something to the window in front, whichever it is.
fn in_front(cx: &mut App, act: fn(&mut Window)) {
    let Some(window) = cx.active_window() else {
        return;
    };
    // Not while it is at work, as with the key that asked for this.
    cx.defer(move |cx| {
        let _ = window.update(cx, |_, window, _| act(window));
    });
}

/// The menu bar, which names what the sidebar does next.
fn set_menus(sidebar_shows: bool, there: window::Sometimes, cx: &mut App) {
    let sidebar = if sidebar_shows {
        "Hide Sidebar"
    } else {
        "Show Sidebar"
    };
    let sections = window::Section::numbered()
        .filter(|(_, section)| there.has(*section))
        .map(|(at, section)| MenuItem::action(section.title(), ShowSection(at)));
    cx.set_menus([
        Menu::new("hideCore").items([
            MenuItem::action("About hideCore", About),
            #[cfg(target_os = "macos")]
            MenuItem::action("Check for Updates…", CheckForUpdates),
            MenuItem::separator(),
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            #[cfg(target_os = "macos")]
            MenuItem::action("Hide hideCore", Hide),
            #[cfg(target_os = "macos")]
            MenuItem::action("Hide Others", HideOthers),
            #[cfg(target_os = "macos")]
            MenuItem::action("Show All", ShowAll),
            #[cfg(target_os = "macos")]
            MenuItem::separator(),
            MenuItem::action("Quit hideCore", Quit),
        ]),
        Menu::new("File").items([MenuItem::action("Close Window", CloseWindow)]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
            MenuItem::separator(),
            MenuItem::action("Search", Search),
        ]),
        Menu::new("View").items(
            sections
                .chain([
                    MenuItem::separator(),
                    MenuItem::action(sidebar, ToggleSidebar),
                ])
                .collect::<Vec<_>>(),
        ),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
        ]),
        Menu::new("Help").items([
            MenuItem::action("hideCore Guide", OpenGuide),
            MenuItem::action("Welcome to hideCore", ShowWelcome),
        ]),
    ]);
}

/// The icon X11 shows in title bars and task switchers. The other systems
/// take it from the application's bundle or executable.
fn window_icon() -> Option<Arc<RgbaImage>> {
    static ICON: OnceLock<Option<Arc<RgbaImage>>> = OnceLock::new();
    ICON.get_or_init(|| {
        image::load_from_memory_with_format(ICON_PNG, image::ImageFormat::Png)
            .inspect_err(|error| log::warn!("could not decode the icon: {error}"))
            .ok()
            .map(|icon| Arc::new(icon.into_rgba8()))
    })
    .clone()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_icon_decodes() {
        assert_eq!(
            super::window_icon().expect("an icon").dimensions(),
            (256, 256)
        );
    }

    /// Its dark gradient goes one shade at a time. Drawn through an SVG filter it
    /// jumps three or four, which shows as bands: see `assets/icons/hidecore.svg`.
    #[test]
    fn the_icon_has_no_bands() {
        let icon = super::window_icon().expect("an icon");
        // Left of the cells, between the corners.
        for y in 64..192 {
            let (above, here) = (icon.get_pixel(40, y - 1), icon.get_pixel(40, y));
            let jump = above.0.iter().zip(here.0).map(|(a, b)| a.abs_diff(b)).max();
            assert!(jump <= Some(1), "at {y}: {above:?}, then {here:?}");
        }
        // The browsers draw these themselves.
        for svg in [
            include_str!("../../../assets/icons/hidecore.svg"),
            include_str!("../../../site/logo.svg"),
            include_str!("../../../site/tile.svg"),
        ] {
            let mut lines = svg.lines();
            let filtered = |line: &str| line.contains("url(#body)") && line.contains("filter=");
            assert!(!lines.any(filtered), "a gradient goes through a filter");
        }
    }
}
