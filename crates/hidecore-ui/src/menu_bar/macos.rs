//! The item in macOS's menu bar.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{ActivationPolicy, App, Task};
use tray_icon::menu::{IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use super::icon::Frame;
use super::{Command, Entry, Told};
use crate::shown;

pub struct Item {
    tray: TrayIcon,
    commands: Rc<RefCell<HashMap<String, Command>>>,
    _clicks: Task<()>,
}

impl Item {
    pub fn new(
        tell: mpsc::UnboundedSender<Told>,
        cx: &mut App,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let commands = Rc::new(RefCell::new(HashMap::<String, Command>::new()));
        let (say, mut clicks) = mpsc::unbounded();
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            let _ = say.unbounded_send(event.id.0);
        })));
        let known = commands.clone();
        let clicks = cx.spawn(async move |_| {
            while let Some(id) = clicks.next().await {
                // Or one of a menu that is gone, for something that is gone too.
                if let Some(command) = known.borrow().get(&id) {
                    let _ = tell.unbounded_send(Told::Clicked(command.clone()));
                }
            }
        });
        Ok(Self {
            tray: tray()?,
            commands,
            _clicks: clicks,
        })
    }

    pub fn draw(&mut self, frame: Frame) -> Result<(), Box<dyn std::error::Error>> {
        self.tray.set_icon_templated(Some(icon(frame)?))?;
        Ok(())
    }

    pub fn set(&mut self, entries: &[Entry]) -> tray_icon::menu::Result<()> {
        let mut commands = HashMap::new();
        let menu = Menu::new();
        for item in build(entries, &mut commands)? {
            menu.append(&*item)?;
        }
        self.tray.set_menu(Some(Box::new(menu)));
        self.commands.replace(commands);
        Ok(())
    }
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

fn tray() -> Result<TrayIcon, Box<dyn std::error::Error>> {
    let tray = TrayIconBuilder::new()
        // In the color that the bar has now.
        .with_icon_templated(icon(Frame::asleep())?)
        .with_tooltip("hideCore")
        .build()?;
    Ok(tray)
}

/// 18 points, for a screen with two pixels in one. macOS takes only the shape.
fn icon(frame: Frame) -> Result<Icon, tray_icon::BadIcon> {
    const SIDE: u32 = 36;
    let cover = frame.cover(SIDE);
    let pixels = cover.into_iter().flat_map(|cover| [0, 0, 0, cover]);
    Icon::from_rgba(pixels.collect(), SIDE, SIDE)
}

/// Takes the app off the screen and out of the Dock. Its window stays as it
/// is, to come back at once.
pub fn put_away(cx: &mut App) {
    cx.hide();
    cx.set_activation_policy(ActivationPolicy::Accessory);
}

pub fn show_window(cx: &mut App) {
    cx.set_activation_policy(ActivationPolicy::Regular);
    cx.activate(true);
    shown::in_window(cx, |window, _| window.activate_window());
}
