//! The app without its window, on Linux and Windows: only its item in the tray is there.

use std::time::Duration;

#[cfg(windows)]
use gpui::TaskExt as _;
use gpui::{App, AppContext, Entity, Global};

use super::MenuBar;
use crate::notifications::Notifier;
use crate::store::Store;
use crate::updates::Updates;
use crate::window::MainWindow;
use crate::{shown, window};

/// What the window showed when it went.
struct Away(Entity<MainWindow>);

impl Global for Away {}

/// An app that came at login: its item in the tray, before it has a window.
pub struct Early {
    pub store: Entity<Store>,
    pub menu_bar: Entity<MenuBar>,
    pub updates: Entity<Updates>,
    pub notifier: Entity<Notifier>,
}

impl Global for Early {}

impl Early {
    fn new(cx: &mut App) -> Self {
        let store = cx.new(Store::new);
        let menu_bar = cx.new(|cx| MenuBar::new(store.clone(), cx));
        let updates = cx.new(|cx| Updates::new(store.clone(), cx));
        let notifier = cx.new(|cx| Notifier::new(store.clone(), updates.clone(), cx));
        Self {
            store,
            menu_bar,
            updates,
            notifier,
        }
    }

    /// For the first window: what there is, or a beginning.
    pub fn take(cx: &mut App) -> Self {
        if is_early(cx) {
            cx.remove_global()
        } else {
            Self::new(cx)
        }
    }
}

/// How long the tray may take to have the item. Without it nobody could find the app.
const PATIENCE: Duration = Duration::from_secs(60);

/// Begins with the item only.
pub fn without_a_window(cx: &mut App) {
    let early = Early::new(cx);
    let menu_bar = early.menu_bar.clone();
    // Before the item, whose word on the tray goes by it.
    cx.set_global(early);
    menu_bar.update(cx, |menu_bar, cx| menu_bar.set_wanted(true, cx));
    #[cfg(windows)]
    cx.defer(rest);
    cx.spawn(async move |cx| {
        cx.background_executor().timer(PATIENCE).await;
        cx.update(|cx| {
            let early = cx.try_global::<Early>();
            if early.is_some_and(|early| !early.menu_bar.read(cx).shows()) {
                cx.quit();
            }
        });
    })
    .detach();
}

/// Whether the app came at login and nobody has opened its window yet.
pub fn is_early(cx: &App) -> bool {
    cx.has_global::<Early>()
}

/// Closes the window and keeps what is in it: no window can be hidden on Wayland, and
/// GPUI hides none on Windows.
pub fn put_away(cx: &mut App) {
    // Not while it is at work, as with the click that asked for this.
    cx.defer(|cx| {
        let Some(shown) = shown::take(cx) else { return };
        let kept = shown.update(cx, |root, window, cx| {
            let main = root.downcast::<MainWindow>().ok()?;
            main.update(cx, |main, cx| main.keep_place(cx));
            window.remove_window();
            Some(Away(main))
        });
        if let Ok(Some(away)) = kept {
            cx.set_global(away);
        }
        #[cfg(windows)]
        cx.defer(rest);
    });
}

/// Lets go of the graphics while no window needs them. On Windows, GPUI wakes up at every
/// refresh of the screen as long as it has them, also with nothing to draw.
#[cfg(windows)]
fn rest(cx: &mut App) {
    // It may be back already.
    if shown::window(cx).is_none() && cx.graphical_environment().is_some() {
        cx.request_windowing(gpui::WindowingRequest::Headless)
            .detach_and_log_err(cx);
    }
}

/// Takes the graphics again, for a window.
#[cfg(windows)]
pub fn wake(cx: &mut App) {
    if cx.graphical_environment().is_none() {
        let here = gpui::WindowingRequest::Windowed(gpui::GraphicalEnvironment::detect());
        // Done when the call returns: there is nothing to wait for on Windows.
        cx.request_windowing(here).detach_and_log_err(cx);
    }
}

/// Brings the window back, or to the front.
pub fn show_window(cx: &mut App) {
    if shown::window(cx).is_some() {
        shown::in_window(cx, |window, _| window.activate_window());
    } else if cx.has_global::<Away>() {
        let Away(main) = cx.remove_global();
        window::open(Some(main), true, cx);
    } else if is_early(cx) {
        window::open(None, true, cx);
    }
}
