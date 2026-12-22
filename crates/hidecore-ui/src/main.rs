//! The hideCore app.

// Opened from Explorer, it needs no console window behind it.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod acknowledgements;
mod activity;
mod builds;
mod choices;
mod chrome;
mod commands;
mod container;
mod containers;
mod daemon;
mod engine;
mod files;
mod icons;
mod images;
#[cfg(target_os = "linux")]
mod instance;
mod list;
mod machine;
mod machines;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod menu_bar;
mod networks;
mod new_machine;
mod pane;
mod projects;
mod prompt;
mod remembered;
mod settings;
mod shown;
mod sidebar;
mod store;
mod table;
mod text_field;
mod theme;
mod updates;
mod volumes;
mod welcome;
mod widgets;
mod window;

use std::sync::{Arc, OnceLock};

use gpui::{App, KeyBinding, Menu, MenuItem, actions};
use gpui_platform::application;
use image::RgbaImage;

const APP_ID: &str = "io.github.youhide.hidecore";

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
        CheckForUpdates,
        CloseWindow,
        FocusNext,
        FocusPrevious,
        Hide,
        HideOthers,
        Quit,
        OpenSettings,
        Search,
        ShowAll,
        ShowWelcome,
        ToggleSidebar,
    ]
);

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

fn main() {
    env_logger::init();
    // An app by itself is somebody's work on it, beside the one they use.
    #[cfg(target_os = "linux")]
    let instance = match daemon::command().map(|_| instance::find()) {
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
    #[cfg(target_os = "linux")]
    let application = application.with_quit_mode(gpui::QuitMode::Explicit);
    // Opened again, from the Finder or the Dock, while its window is away.
    #[cfg(target_os = "macos")]
    application.on_reopen(menu_bar::show_window);
    application.run(|cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("tab", FocusNext, None),
            KeyBinding::new("shift-tab", FocusPrevious, None),
            KeyBinding::new(command!("f"), Search, None),
            KeyBinding::new(command!(","), OpenSettings, None),
            KeyBinding::new(command!("w"), CloseWindow, None),
            KeyBinding::new(command!("q"), Quit, None),
        ]);
        #[cfg(target_os = "macos")]
        cx.bind_keys([
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("alt-cmd-h", HideOthers, None),
            KeyBinding::new("ctrl-cmd-s", ToggleSidebar, None),
        ]);
        #[cfg(not(target_os = "macos"))]
        cx.bind_keys([KeyBinding::new("ctrl-b", ToggleSidebar, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_action(|_: &Hide, cx| cx.hide());
        cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
        cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
        prompt::init(cx);
        remembered::init(cx);
        window::open(None, cx);
        #[cfg(target_os = "linux")]
        if let Some(instance) = instance {
            instance.listen(cx);
        }
        cx.activate(true);
    });
}

/// The menu bar, which names what the sidebar does next.
fn set_menus(sidebar_shows: bool, cx: &mut App) {
    let sidebar = if sidebar_shows {
        "Hide Sidebar"
    } else {
        "Show Sidebar"
    };
    cx.set_menus([
        Menu::new("hideCore").items([
            #[cfg(target_os = "macos")]
            MenuItem::action("Check for Updates…", CheckForUpdates),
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
        Menu::new("Edit").items([MenuItem::action("Search", Search)]),
        Menu::new("View").items([MenuItem::action(sidebar, ToggleSidebar)]),
        Menu::new("Window").items([MenuItem::action("Close", CloseWindow)]),
        Menu::new("Help").items([MenuItem::action("Welcome to hideCore", ShowWelcome)]),
    ]);
}

/// The icon X11 shows in title bars and task switchers. The other systems
/// take it from the application's bundle or executable.
fn window_icon() -> Option<Arc<RgbaImage>> {
    static ICON: OnceLock<Option<Arc<RgbaImage>>> = OnceLock::new();
    ICON.get_or_init(|| {
        let png = include_bytes!("../../../assets/icons/hidecore.png");
        image::load_from_memory_with_format(png, image::ImageFormat::Png)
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
}
