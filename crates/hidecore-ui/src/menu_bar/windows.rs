//! The item in the tray of Windows, beside the clock.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use futures::channel::mpsc;
use gpui::App;
use tray_icon::menu::{Menu, MenuEvent};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use super::{Command, Entry, Told, menu};

/// Its icon in the program, for a light taskbar and a dark one: see `build.rs`.
const ICON: u16 = 2;

thread_local! {
    /// The item that is there. What hears of clicks is set once for the whole process,
    /// while an item comes and goes with the setting.
    static SHOWN: RefCell<Weak<Shown>> = const { RefCell::new(Weak::new()) };
}

pub struct Item(Rc<Shown>);

struct Shown {
    tray: TrayIcon,
    tell: mpsc::UnboundedSender<Told>,
    entries: RefCell<Vec<Entry>>,
    commands: RefCell<HashMap<String, Command>>,
    /// The menu before this one, which may be open still.
    before: RefCell<Option<Menu>>,
    menu: RefCell<Option<Menu>>,
}

impl Item {
    pub fn new(
        tell: mpsc::UnboundedSender<Told>,
        _: &mut App,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        // Windows calls both in the thread that has the item.
        TrayIconEvent::set_event_handler(Some(|event| {
            if let Some(shown) = SHOWN.with_borrow(Weak::upgrade) {
                shown.pointed(&event);
            }
        }));
        MenuEvent::set_event_handler(Some(Arc::new(|event: MenuEvent| {
            if let Some(shown) = SHOWN.with_borrow(Weak::upgrade) {
                shown.chosen(&event.id.0);
            }
        })));
        let tray = TrayIconBuilder::new()
            // In the size that the taskbar has at this scale.
            .with_icon(Icon::from_resource(ICON, None)?)
            .with_tooltip("hideCore")
            .with_menu_on_left_click(false)
            .build()?;
        let shown = Rc::new(Shown {
            tray,
            tell,
            entries: RefCell::default(),
            commands: RefCell::default(),
            before: RefCell::default(),
            menu: RefCell::default(),
        });
        SHOWN.set(Rc::downgrade(&shown));
        Ok(Self(shown))
    }

    #[expect(clippy::unnecessary_wraps, reason = "as on macOS")]
    pub fn set(&mut self, entries: &[Entry]) -> Result<(), std::convert::Infallible> {
        self.0.entries.replace(entries.to_vec());
        Ok(())
    }
}

impl Shown {
    fn pointed(&self, event: &TrayIconEvent) {
        let TrayIconEvent::Click {
            button,
            button_state: MouseButtonState::Up,
            ..
        } = event
        else {
            return;
        };
        match button {
            MouseButton::Left => self.say(Command::Open),
            // The menu opens as soon as this is done. It is made only now: one that is
            // open cannot be changed, and would close.
            MouseButton::Right => self.make_menu(),
            MouseButton::Middle => {}
        }
    }

    fn make_menu(&self) {
        match menu::of(&self.entries.borrow()) {
            Ok((menu, commands)) => {
                self.tray.set_menu(Some(Box::new(menu.clone())));
                self.commands.replace(commands);
                self.before.replace(self.menu.replace(Some(menu)));
            }
            Err(error) => log::error!("the menu in the tray: {error}"),
        }
    }

    fn chosen(&self, id: &str) {
        let command = self.commands.borrow().get(id).cloned();
        if let Some(command) = command {
            self.say(command);
        }
    }

    fn say(&self, command: Command) {
        let _ = self.tell.unbounded_send(Told::Clicked(command));
    }
}
