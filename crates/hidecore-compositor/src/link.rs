//! The stream to the program that shows the windows.
//!
//! What goes out next is chosen when there is room for it, and nothing waits behind it: so a letter
//! waits for one message of another window's picture, and not for the picture.

use std::os::fd::OwnedFd;
use std::time::Instant;

use hidecore_desktop::wire::{self, BYTES, Decoder};
use hidecore_desktop::{Button, FromGuest, FromScreen, Held, Keyboard, Pointer, VERSION};
use rustix::event::PollFlags;
use rustix::io::Errno;
use rustix::net::{RecvFlags, SendFlags, recv, send};
use smithay::backend::input::{Axis, AxisSource, ButtonState, KeyState};
use smithay::input::keyboard::{FilterResult, ModifiersState};
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
use smithay::utils::SERIAL_COUNTER;

use crate::app::{App, scale, states};
use crate::window::Window;
use crate::xkb;

/// What the kernel keeps for us, about: more would only wait there.
const KEPT: usize = 32 << 10;

pub struct Link {
    stream: OwnedFd,
    came: Decoder,
    out: Vec<u8>,
    /// How much of `out` is gone.
    sent: usize,
    /// It has said what it is, and was answered.
    pub is_open: bool,
    /// Whose turn it is: large pictures and small ones by turns, if there are both.
    is_large: bool,
}

impl Link {
    pub fn new(stream: OwnedFd) -> rustix::io::Result<Self> {
        rustix::io::ioctl_fionbio(&stream, true)?;
        rustix::net::sockopt::set_socket_send_buffer_size(&stream, KEPT)?;
        Ok(Self {
            stream,
            came: Decoder::default(),
            out: Vec::new(),
            sent: 0,
            is_open: false,
            is_large: false,
        })
    }

    pub fn stream(&self) -> &OwnedFd {
        &self.stream
    }

    /// Reads what came. An error means that the stream is of no use anymore, and an empty one that
    /// it ended.
    pub fn read(&mut self, app: &mut App) -> Result<(), String> {
        let mut room = [0; 16 << 10];
        loop {
            match recv(&self.stream, &mut room, RecvFlags::empty()) {
                Ok((_, 0)) => return Err(String::new()),
                Ok((_, read)) => self.came.push(&room[..read]),
                Err(Errno::AGAIN) => return Ok(()),
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.to_string()),
            }
            loop {
                let message = self.came.take::<FromScreen>();
                match message.map_err(|error| error.to_string())? {
                    Some((message, bytes)) => {
                        // Mostly there are none.
                        let bytes = bytes.to_vec();
                        self.heard(app, message, &bytes)?;
                    }
                    None => break,
                }
            }
        }
    }

    fn heard(&mut self, app: &mut App, message: FromScreen, bytes: &[u8]) -> Result<(), String> {
        match (self.is_open, message) {
            (
                false,
                FromScreen::Hello {
                    version,
                    screens,
                    keyboard,
                },
            ) => {
                wire::encode(&FromGuest::Hello { version: VERSION }, &[], &mut self.out);
                self.is_open = true;
                if version != VERSION || screens.is_empty() {
                    // It reads ours, and says so to the user.
                    self.write(app)?;
                    return Err(format!(
                        "it speaks version {version}, and this is {VERSION}"
                    ));
                }
                app.set_screens(&screens);
                set_keyboard(app, &keyboard)?;
                Ok(())
            }
            (false, _) => Err("it did not say what it is".to_owned()),
            (true, message) => hear(app, message, bytes),
        }
    }

    /// What there is to wait for.
    pub fn wants(&self, app: &mut App) -> PollFlags {
        if self.sent < self.out.len() || (self.is_open && has_news(app)) {
            PollFlags::IN | PollFlags::OUT
        } else {
            PollFlags::IN
        }
    }

    /// Writes as long as there is room and something to say.
    pub fn write(&mut self, app: &mut App) -> Result<(), String> {
        loop {
            if self.sent == self.out.len() {
                self.out.clear();
                self.sent = 0;
                if self.is_open {
                    self.next(app);
                }
                if self.out.is_empty() {
                    return Ok(());
                }
            }
            match send(&self.stream, &self.out[self.sent..], SendFlags::NOSIGNAL) {
                Ok(sent) => self.sent += sent,
                Err(Errno::AGAIN) => return Ok(()),
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
    }

    /// Puts what goes next to `out`: one message's worth of pixels at most.
    fn next(&mut self, app: &mut App) {
        // Before a window is gone: the screen's side has nothing for a program without the focus, and
        // one may paste and end its window in the same breath.
        app.clipboard.ask(&mut self.out);
        for window in std::mem::take(&mut app.gone) {
            wire::encode(&FromGuest::Gone { window }, &[], &mut self.out);
        }
        for window in app.windows.iter_mut().filter(|window| window.is_ready) {
            if !std::mem::replace(&mut window.told, true) {
                let facts = FromGuest::Window(window.facts.clone());
                wire::encode(&facts, &[], &mut self.out);
                window.known = true;
            }
            let number = window.facts.window;
            for wish in std::mem::take(&mut window.wishes) {
                let wish = FromGuest::Wish {
                    window: number,
                    wish,
                };
                wire::encode(&wish, &[], &mut self.out);
            }
            if let Some((cursor, bytes)) = window.cursor.take() {
                let cursor = FromGuest::Cursor {
                    window: number,
                    cursor,
                };
                wire::encode(&cursor, &bytes, &mut self.out);
            }
        }
        app.clipboard.next(&mut self.out);
        let mut later = Vec::new();
        for window in app.windows.iter_mut().filter(|window| window.known) {
            if window.begin() {
                later.append(&mut window.callbacks);
            }
        }
        app.draw_on_later(later);
        // The one that was served longest ago, of the small ones or of the large ones.
        let of = |is_large: bool, app: &App| {
            let windows = app.windows.iter().enumerate();
            windows
                .filter(|(_, window)| window.left().is_some_and(|left| (left > BYTES) == is_large))
                .min_by_key(|(_, window)| window.served)
                .map(|(place, _)| place)
        };
        let Some(place) = of(self.is_large, app).or_else(|| of(!self.is_large, app)) else {
            return;
        };
        self.is_large = !self.is_large;
        let window = &mut app.windows[place];
        window.served = Instant::now();
        let callbacks = window.send(&mut self.out);
        app.draw_on(callbacks);
    }
}

fn has_news(app: &mut App) -> bool {
    let mut later = Vec::new();
    let mut has = !app.gone.is_empty() || app.clipboard.has_news();
    for window in app.windows.iter_mut().filter(|window| window.is_ready) {
        has |= !window.told || !window.wishes.is_empty() || window.cursor.is_some();
        if window.known {
            if window.begin() {
                later.append(&mut window.callbacks);
            }
            has |= window.left().is_some();
        }
    }
    app.draw_on_later(later);
    has
}

fn set_keyboard(app: &mut App, keyboard: &Keyboard) -> Result<(), String> {
    let handle = app.seat.get_keyboard().expect("it has one");
    let number = |number: u32| i32::try_from(number.min(10_000)).expect("short");
    let (rate, delay) = (number(keyboard.rate), number(keyboard.delay));
    handle.change_repeat_info(rate, delay);
    let layout = xkb::layout(keyboard);
    let failed = |error: &dyn std::fmt::Display| format!("the keyboard's layout: {error}");
    let set = handle.set_keymap_from_string(app, layout.clone());
    set.map_err(|error| failed(&error))?;
    let has = app.old.has(&layout, (rate, delay));
    has.map_err(|error| failed(&error))?;
    app.tell_held();
    Ok(())
}

fn hear(app: &mut App, message: FromScreen, bytes: &[u8]) -> Result<(), String> {
    match message {
        FromScreen::Hello { .. } => return Err("it said twice what it is".to_owned()),
        FromScreen::Screens { screens } => {
            if !screens.is_empty() {
                app.set_screens(&screens);
            }
        }
        FromScreen::Keyboard { keyboard } => set_keyboard(app, &keyboard)?,
        FromScreen::Configure {
            window,
            number,
            size,
            scale: pixels,
            active,
            maximized,
            fullscreen,
            resizing,
        } => {
            // One that is gone by now: the screen will hear of it.
            let Some(window) = app.window(window) else {
                return Ok(());
            };
            // Where a menu is and how large is not the screen's to say.
            let Some(toplevel) = window.toplevel().cloned() else {
                window.ask(None, number);
                let surface = window.surface().clone();
                app.show_scale(&surface, scale(pixels));
                return Ok(());
            };
            let wanted = [
                (State::Activated, active),
                (State::Maximized, maximized),
                (State::Fullscreen, fullscreen),
                (State::Resizing, resizing),
            ];
            states(&toplevel, wanted, size);
            window.ask(toplevel.send_pending_configure(), number);
            app.show_scale(toplevel.wl_surface(), scale(pixels));
        }
        FromScreen::Taken { window, number } => {
            let callbacks = app.window(window).map(|window| window.taken(number));
            app.draw_on(callbacks.unwrap_or_default());
        }
        FromScreen::Focus { window, held } => focus(app, window, held),
        FromScreen::Key { code, down, time } => key(app, code, down, time),
        FromScreen::Pointer {
            window,
            pointer,
            time,
        } => point(app, window, pointer, time),
        FromScreen::Close { window } => match app.window(window).map(|window| window.toplevel()) {
            Some(Some(toplevel)) => toplevel.send_close(),
            Some(None) => app.dismiss(window),
            None => {}
        },
        FromScreen::Room { window, room } => app.has_room(window, room),
        FromScreen::Clipboard { has_text } => app.has_clipboard(has_text),
        FromScreen::Pasted { number, last } => app.clipboard.came(number, bytes, last)?,
    }
    Ok(())
}

fn key(app: &mut App, code: u32, down: bool, time: u32) {
    if code == 0 || code > xkb::LAST {
        return;
    }
    let keyboard = app.seat.get_keyboard().expect("it has one");
    let code = (code + xkb::FIRST).into();
    if keyboard.pressed_keys().contains(&code) == down {
        return;
    }
    let state = if down {
        KeyState::Pressed
    } else {
        KeyState::Released
    };
    let serial = SERIAL_COUNTER.next_serial();
    keyboard.input::<(), _>(app, code, state, serial, time, |_, _, _| {
        FilterResult::Forward
    });
}

pub fn focus(app: &mut App, window: Option<u32>, held: Held) {
    let keyboard = app.seat.get_keyboard().expect("it has one");
    // A menu stays open as long as the window that it was opened from has the focus.
    if let Some(menu) = app.menus.last().copied()
        && app.root(menu) != window
    {
        app.closes_menus();
    }
    app.focused = None;
    // Whoever had it hears that it is gone, and nothing of the keys.
    keyboard.set_focus(app, None, SERIAL_COUNTER.next_serial());
    let time = app.now();
    for code in keyboard.pressed_keys() {
        key(app, code.raw() - xkb::FIRST, false, time);
    }
    let locks = ModifiersState {
        caps_lock: held.locks.caps,
        num_lock: held.locks.num,
        ..ModifiersState::default()
    };
    keyboard.set_modifier_state(locks);
    for code in held.keys {
        key(app, code, true, time);
    }
    app.focused = window;
    app.direct_keys();
}

fn point(app: &mut App, number: u32, said: Pointer, time: u32) {
    let pointer = app.seat.get_pointer().expect("it has one");
    let serial = SERIAL_COUNTER.next_serial();
    if app.over != Some(number) && !matches!(said, Pointer::At { .. }) {
        return;
    }
    match said {
        Pointer::At { x, y } => {
            // JSON has no numbers without an end, but large ones.
            let (x, y) = (x.clamp(-1e6, 1e6), y.clamp(-1e6, 1e6));
            if app.window(number).is_none() {
                return;
            }
            let is_new = app.over != Some(number);
            app.over = Some(number);
            app.moves(number, (x, y), time);
            if is_new {
                app.show_cursor();
            }
        }
        Pointer::Left => {
            let location = pointer.current_location();
            let event = MotionEvent {
                location,
                serial,
                time,
            };
            pointer.motion(app, None, &event);
            app.over = None;
        }
        Pointer::Button { button, down } => {
            // As Linux numbers them.
            let button = match button {
                Button::Left => 0x110,
                Button::Right => 0x111,
                Button::Middle => 0x112,
                Button::Back => 0x113,
                Button::Forward => 0x114,
            };
            let state = if down {
                ButtonState::Pressed
            } else {
                ButtonState::Released
            };
            let event = ButtonEvent {
                serial,
                time,
                button,
                state,
            };
            if down {
                app.is_pressed(time);
            }
            pointer.button(app, &event);
        }
        Pointer::Scroll { x, y, fine } => {
            let source = if fine {
                AxisSource::Finger
            } else {
                AxisSource::Wheel
            };
            let mut frame = AxisFrame::new(time).source(source);
            for (axis, by) in [(Axis::Horizontal, x), (Axis::Vertical, y)] {
                let by = by.clamp(-1e5, 1e5);
                if by != 0.0 {
                    frame = frame.value(axis, by);
                    if !fine {
                        // A step of a wheel is 15 points to programs, and 120 to those who count.
                        #[allow(clippy::cast_possible_truncation, reason = "just clamped")]
                        let steps = (by * 8.0).round() as i32;
                        frame = frame.v120(axis, steps);
                    }
                }
            }
            pointer.axis(app, frame);
        }
        Pointer::ScrollEnd => {
            let frame = AxisFrame::new(time).source(AxisSource::Finger);
            let frame = frame.stop(Axis::Horizontal).stop(Axis::Vertical);
            pointer.axis(app, frame);
        }
    }
    pointer.frame(app);
}

/// The stream ended: nobody sees, types or points anymore. The windows stay, for the next one.
pub fn closed(app: &mut App) {
    focus(app, None, Held::default());
    if let Some(over) = app.over {
        let time = app.now();
        point(app, over, Pointer::Left, time);
    }
    // None that is left open would be of any use to who comes next.
    let menus = app.windows.iter().filter(|window| window.facts.is_menu);
    for menu in menus.map(|menu| menu.facts.window).collect::<Vec<_>>() {
        app.dismiss(menu);
    }
    app.clipboard.forget_screen();
    app.gone.clear();
    let callbacks: Vec<_> = app
        .windows
        .iter_mut()
        .flat_map(Window::forget_screen)
        .collect();
    // For the next screen. Until then, nobody has to draw.
    if let Some(window) = app.windows.first_mut() {
        window.callbacks.extend(callbacks);
    }
}
