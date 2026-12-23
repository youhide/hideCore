//! The item in a Linux desktop's tray: a StatusNotifierItem and its menu, over
//! D-Bus. KDE has such a tray, and GNOME with the extension AppIndicator, which
//! Ubuntu brings.

use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc;
use futures::future::{Either, select};
use gpui::{App, AppContext, Entity, Global, Task, WindowBounds};
use ksni::menu::{StandardItem, SubMenu};
use ksni::{Icon, MenuItem, OfflineReason, ToolTip, TrayMethods};

use super::{Command, Entry, MenuBar, Told};
use crate::store::Store;
use crate::window::MainWindow;
use crate::{shown, window};

/// How long a tray may be gone before the app comes back by itself: a panel that
/// starts again is there in less.
const GONE: Duration = Duration::from_secs(5);

/// How long until it is tried again with a tray that does not answer: less than
/// [`GONE`], so that the window stays away meanwhile.
const AGAIN: Duration = Duration::from_secs(2);

/// The icon by name, which the panel draws in its own color.
const ICON: &str = "hidecore-tray-symbolic";

pub struct Item {
    entries: mpsc::UnboundedSender<Vec<Entry>>,
    _presence: Task<()>,
}

impl Item {
    pub fn new(
        tell: mpsc::UnboundedSender<Told>,
        cx: &mut App,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let (seen, sight) = mpsc::unbounded();
        let tray = Tray {
            entries: Vec::new(),
            tell: tell.clone(),
            seen,
            offline: Arc::default(),
            refused: None,
            icons: icons(),
            pixmap: pixmap()?,
        };
        let (entries, told) = mpsc::unbounded();
        let executor = cx.background_executor().clone();
        let again = {
            let executor = executor.clone();
            move || executor.timer(AGAIN)
        };
        let gone = move || executor.timer(GONE);
        let presence = cx.background_spawn(follow(sight, tell, gone));
        // It waits for the panel, which the window must not, and takes the item out of
        // the tray when this one is dropped.
        cx.background_spawn(run(tray, told, again)).detach();
        Ok(Self {
            entries,
            _presence: presence,
        })
    }

    #[expect(clippy::unnecessary_wraps, reason = "as on macOS")]
    pub fn set(&mut self, entries: &[Entry]) -> Result<(), std::convert::Infallible> {
        let _ = self.entries.unbounded_send(entries.to_vec());
        Ok(())
    }
}

/// Puts the item in the tray, now or when there is one, and keeps its menu. It goes
/// with its [`Item`].
async fn run<F: Future>(
    mut tray: Tray,
    mut entries: mpsc::UnboundedReceiver<Vec<Entry>>,
    wait: impl Fn() -> F,
) {
    loop {
        let (refused, mut refusal) = mpsc::unbounded();
        tray.refused = Some(refused);
        match tray.again().assume_sni_available(true).spawn().await {
            Ok(handle) => {
                handle.update(|tray| tray.say()).await;
                loop {
                    match select(entries.next(), refusal.next()).await {
                        Either::Left((Some(newer), _)) => {
                            tray.entries.clone_from(&newer);
                            handle.update(|tray| tray.entries = newer).await;
                        }
                        Either::Left((None, _)) => return handle.shutdown().await,
                        Either::Right(_) => break,
                    }
                }
            }
            Err(error) => log::warn!("no item in the tray yet: {error}"),
        }
        wait().await;
        loop {
            match entries.try_recv() {
                Ok(newer) => tray.entries = newer,
                Err(error) if error.is_closed() => return,
                Err(_) => break,
            }
        }
    }
}

#[derive(Clone)]
struct Tray {
    entries: Vec<Entry>,
    tell: mpsc::UnboundedSender<Told>,
    /// Whether there is a tray, whenever that changes.
    seen: mpsc::UnboundedSender<bool>,
    offline: Arc<AtomicBool>,
    /// Told when the tray would not have the item, which then has to be put there
    /// anew.
    refused: Option<mpsc::UnboundedSender<()>>,
    /// The folder with the icon, where hideCore is whole.
    icons: Option<String>,
    /// For a panel that does not find it.
    pixmap: Vec<Icon>,
}

impl Tray {
    /// The same, for another try.
    fn again(&self) -> Self {
        self.offline.store(false, Ordering::SeqCst);
        self.clone()
    }

    fn saw(&self, there: bool) {
        self.offline.store(!there, Ordering::SeqCst);
        let _ = self.seen.unbounded_send(there);
    }

    /// Tells what was not told yet: that all went well.
    fn say(&self) {
        if !self.offline.load(Ordering::SeqCst) {
            let _ = self.seen.unbounded_send(true);
        }
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        crate::APP_ID.to_owned()
    }

    fn title(&self) -> String {
        "hideCore".to_owned()
    }

    fn icon_theme_path(&self) -> String {
        self.icons.clone().unwrap_or_default()
    }

    fn icon_name(&self) -> String {
        self.icons
            .as_ref()
            .map(|_| ICON.to_owned())
            .unwrap_or_default()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.pixmap.clone()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: self.title(),
            ..ToolTip::default()
        }
    }

    fn activate(&mut self, _: i32, _: i32) {
        let _ = self.tell.unbounded_send(Told::Clicked(Command::Open));
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        build(&self.entries)
    }

    fn watcher_online(&self) {
        self.saw(true);
    }

    /// Whether to wait for the next one.
    fn watcher_offline(&self, reason: OfflineReason) -> bool {
        self.saw(false);
        // One that is there and does not answer is not announced again. As a session
        // or a panel begins, KDE's has its name before it answers.
        let refused = match reason {
            OfflineReason::Error(ksni::Error::Watcher(why)) => {
                !matches!(why, zbus::fdo::Error::ServiceUnknown(_))
            }
            OfflineReason::Error(_) => true,
            _ => false,
        };
        if refused && let Some(tell) = &self.refused {
            let _ = tell.unbounded_send(());
        }
        !refused
    }
}

fn build(entries: &[Entry]) -> Vec<MenuItem<Tray>> {
    let entries = entries.iter().map(|entry| match entry {
        Entry::Text(text) => StandardItem {
            label: plain(text),
            enabled: false,
            ..StandardItem::default()
        }
        .into(),
        Entry::Item(title, command) => {
            let command = command.clone();
            StandardItem {
                label: plain(title),
                activate: Box::new(move |tray: &mut Tray| {
                    let _ = tray.tell.unbounded_send(Told::Clicked(command.clone()));
                }),
                ..StandardItem::default()
            }
            .into()
        }
        Entry::Submenu(title, entries) => SubMenu {
            label: plain(title),
            submenu: build(entries),
            ..SubMenu::default()
        }
        .into(),
        Entry::Separator => MenuItem::Separator,
    });
    entries.collect()
}

/// A title without a shortcut's mark, which `_` is.
fn plain(title: &str) -> String {
    title.replace('_', "__")
}

/// Tells whether the tray shows, but not of one that is back before `gone` is over.
async fn follow<F: Future>(
    mut sight: mpsc::UnboundedReceiver<bool>,
    tell: mpsc::UnboundedSender<Told>,
    gone: impl Fn() -> F,
) {
    let mut there = sight.next().await;
    while let Some(now) = there {
        if !now {
            let gone = pin!(gone());
            if let Either::Left((next, _)) = select(sight.next(), gone).await {
                there = next;
                continue;
            }
        }
        let _ = tell.unbounded_send(Told::Shows(now));
        there = sight.next().await;
    }
}

/// The folder in which hideCore has the icon, and nothing more: GNOME looks in no
/// folder below it.
fn icons() -> Option<String> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let icons = exe.parent()?.parent()?.join("share/icons");
    let there = icons.join(format!("{ICON}.svg")).is_file();
    there.then(|| icons.to_str().map(str::to_owned))?
}

/// The same drawing in pixels, in white with a dark edge: whether the panel is light
/// or dark cannot be known.
fn pixmap() -> image::ImageResult<Vec<Icon>> {
    let png = include_bytes!("../../../../assets/icons/menu-bar.png");
    let icon = image::load_from_memory_with_format(png, image::ImageFormat::Png)?.into_rgba8();
    let (width, height) = icon.dimensions();
    let alpha = |x: i64, y: i64| match (u32::try_from(x), u32::try_from(y)) {
        (Ok(x), Ok(y)) if x < width && y < height => icon.get_pixel(x, y).0[3],
        _ => 0,
    };
    let mut data = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..i64::from(height) {
        for x in 0..i64::from(width) {
            let own = alpha(x, y);
            let near = [(0, 1), (1, 0), (0, -1), (-1, 0)];
            let near = near.map(|(right, down)| alpha(x + right, y + down));
            let edge = near.into_iter().max().unwrap_or(0).max(own);
            // White over the edge, which is dark.
            let shade = if edge == 0 {
                0
            } else {
                (u16::from(own) * 255 / u16::from(edge)) as u8
            };
            data.extend([edge, shade, shade, shade]);
        }
    }
    Ok(vec![Icon {
        width: width as i32,
        height: height as i32,
        data,
    }])
}

/// What the window had when it went.
struct Away(Entity<MainWindow>, WindowBounds);

impl Global for Away {}

/// An app that came at login: its item in the tray, before it has a window.
pub struct Early {
    pub store: Entity<Store>,
    pub menu_bar: Entity<MenuBar>,
}

impl Global for Early {}

impl Early {
    fn new(cx: &mut App) -> Self {
        let store = cx.new(Store::new);
        let menu_bar = cx.new(|cx| MenuBar::new(store.clone(), cx));
        Self { store, menu_bar }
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

/// Closes the window and keeps what is in it: no window can be hidden on Wayland.
pub fn put_away(cx: &mut App) {
    // Not while it is at work, as with the click that asked for this.
    cx.defer(|cx| {
        let Some(shown) = shown::take(cx) else { return };
        let kept = shown.update(cx, |root, window, _| {
            let main = root.downcast::<MainWindow>().ok()?;
            window.remove_window();
            Some(Away(main, window.window_bounds()))
        });
        if let Ok(Some(away)) = kept {
            cx.set_global(away);
        }
    });
}

/// Brings the window back, or to the front.
pub fn show_window(cx: &mut App) {
    if shown::window(cx).is_some() {
        shown::in_window(cx, |window, _| window.activate_window());
    } else if cx.has_global::<Away>() {
        let Away(main, bounds) = cx.remove_global();
        window::open(Some((main, bounds)), true, cx);
    } else if is_early(cx) {
        window::open(None, true, cx);
    }
}

#[cfg(test)]
mod tests {
    use futures::FutureExt;

    use super::*;

    #[test]
    fn the_icon_is_seen_on_any_panel() {
        let icon = pixmap().unwrap().remove(0);
        assert_eq!(icon.data.len(), (icon.width * icon.height * 4) as usize);
        let has = |pixel: [u8; 4]| icon.data.chunks(4).any(|one| one == pixel);
        assert!(has([255, 255, 255, 255]) && has([0, 0, 0, 0]));
        assert!(icon.data.chunks(4).any(|one| one[0] > 200 && one[1] < 60));
    }

    #[test]
    fn the_menu_is_the_same() {
        let entries = [
            Entry::Text("Running".into()),
            Entry::Separator,
            Entry::Submenu(
                "Open Shell".into(),
                vec![Entry::Item(
                    "my_app".into(),
                    Command::Shell("my_app".into()),
                )],
            ),
        ];
        let menu = build(&entries);
        let [
            MenuItem::Standard(state),
            MenuItem::Separator,
            MenuItem::SubMenu(shells),
        ] = &menu[..]
        else {
            panic!("another menu");
        };
        assert!(!state.enabled);
        let [MenuItem::Standard(shell)] = &shells.submenu[..] else {
            panic!("another submenu");
        };
        assert_eq!((shell.label.as_str(), shell.enabled), ("my__app", true));
    }

    #[test]
    fn a_panel_that_starts_again_is_no_news() {
        let heard = |seen: &[bool], wait: bool| {
            let (say, sight) = mpsc::unbounded();
            let (tell, mut told) = mpsc::unbounded();
            for there in seen {
                say.unbounded_send(*there).unwrap();
            }
            let gone = || async move {
                if wait {
                    futures::future::pending::<()>().await;
                }
            };
            // Until it waits for more.
            assert!(follow(sight, tell, gone).now_or_never().is_none());
            let told = std::iter::from_fn(|| match told.try_recv() {
                Ok(Told::Shows(there)) => Some(there),
                _ => None,
            });
            told.collect::<Vec<_>>()
        };
        assert_eq!(heard(&[true, false, true], true), [true, true]);
        assert_eq!(heard(&[true, false], true), [true]);
        assert_eq!(heard(&[true, false], false), [true, false]);
    }
}
