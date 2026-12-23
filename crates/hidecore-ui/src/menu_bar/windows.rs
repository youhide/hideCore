//! The item in the tray of Windows, beside the clock.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{App, Task};
use hidecore_platform::windows::{Changes, Taskbar};
use tray_icon::menu::{Menu, MenuEvent};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use super::icon::Frame;
use super::{Command, Entry, Told, menu};

/// The taskbar hears of a change when everybody does, and may take its new size only then.
const SETTLED: Duration = Duration::from_secs(1);

thread_local! {
    /// The item that is there. What hears of clicks is set once for the whole process,
    /// while an item comes and goes with the setting.
    static SHOWN: RefCell<Weak<Shown>> = const { RefCell::new(Weak::new()) };
}

pub struct Item {
    shown: Rc<Shown>,
    _changes: Option<Changes>,
    _follows: Task<()>,
}

struct Shown {
    tray: TrayIcon,
    /// What is drawn, and for which taskbar.
    drawn: Cell<(Frame, Taskbar)>,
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
        cx: &mut App,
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
        let (frame, taskbar) = (Frame::asleep(), Taskbar::now());
        let tray = TrayIconBuilder::new()
            .with_icon(icon(frame, taskbar)?)
            .with_tooltip("hideCore")
            .with_menu_on_left_click(false)
            .build()?;
        let shown = Rc::new(Shown {
            tray,
            drawn: Cell::new((frame, taskbar)),
            tell,
            entries: RefCell::default(),
            commands: RefCell::default(),
            before: RefCell::default(),
            menu: RefCell::default(),
        });
        SHOWN.set(Rc::downgrade(&shown));
        let (changed, mut changes) = mpsc::unbounded();
        let told = Changes::tell(move || {
            let _ = changed.unbounded_send(());
        });
        let told =
            told.inspect_err(|error| log::warn!("the taskbar's changes will not be seen: {error}"));
        let follows = Rc::downgrade(&shown);
        let follows = cx.spawn(async move |cx| {
            while changes.next().await.is_some() {
                for wait in [Duration::ZERO, SETTLED] {
                    cx.background_executor().timer(wait).await;
                    let Some(shown) = follows.upgrade() else {
                        return;
                    };
                    shown.look_again();
                }
            }
        });
        Ok(Self {
            shown,
            _changes: told.ok(),
            _follows: follows,
        })
    }

    pub fn draw(&mut self, frame: Frame) -> Result<(), Box<dyn std::error::Error>> {
        let (_, taskbar) = self.shown.drawn.get();
        self.shown.draw(frame, taskbar)
    }

    #[expect(clippy::unnecessary_wraps, reason = "as on macOS")]
    pub fn set(&mut self, entries: &[Entry]) -> Result<(), std::convert::Infallible> {
        self.shown.entries.replace(entries.to_vec());
        Ok(())
    }
}

/// In the color of the system's own icons beside it, and as large as they are.
fn icon(frame: Frame, taskbar: Taskbar) -> Result<Icon, tray_icon::BadIcon> {
    let ink = if taskbar.light { 0 } else { 255 };
    let cover = frame.cover(taskbar.icon).into_iter();
    let pixels = cover.flat_map(|cover| [ink, ink, ink, cover]);
    Icon::from_rgba(pixels.collect(), taskbar.icon, taskbar.icon)
}

impl Shown {
    fn draw(&self, frame: Frame, taskbar: Taskbar) -> Result<(), Box<dyn std::error::Error>> {
        // Kept also if it fails: an Explorer that starts again asks for it.
        self.drawn.set((frame, taskbar));
        self.tray.set_icon(Some(icon(frame, taskbar)?))?;
        Ok(())
    }

    /// Draws it for the taskbar as it is by now.
    fn look_again(&self) {
        let (frame, before) = self.drawn.get();
        let taskbar = Taskbar::now();
        if taskbar != before
            && let Err(error) = self.draw(frame, taskbar)
        {
            log::warn!("the icon in the tray: {error}");
        }
    }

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
