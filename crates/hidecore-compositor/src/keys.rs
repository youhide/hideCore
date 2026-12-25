//! Who the keys go to, and how programs hear of them that know the keyboard only as it was until
//! 2020, before version 7 of `wl_seat`. All of GTK 3 is among them.
//!
//! Smithay gives each of those a file of its own with the layout, which it writes to a folder. The
//! compositor has none that it may write to. So they get what the others get, a file in memory
//! that nobody can change, and hear all else from here.

use std::borrow::Cow;
use std::ffi::CString;
use std::io;
use std::os::fd::AsFd;

use smithay::backend::input::KeyState as Pressed;
use smithay::input::keyboard::{KeyboardTarget, KeysymHandle, ModifiersState, SerializedMods};
use smithay::input::{Seat, SeatState};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_keyboard::{
    self, KeyState, KeymapFormat, WlKeyboard,
};
use smithay::reexports::wayland_server::protocol::wl_pointer::WlPointer;
use smithay::reexports::wayland_server::protocol::wl_seat::{self, WlSeat};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::protocol::wl_touch::WlTouch;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, Resource, delegate_dispatch,
    delegate_global_dispatch,
};
use smithay::utils::{IsAlive, SERIAL_COUNTER, SealedFile, Serial};
use smithay::wayland::seat::{
    KeyboardUserData, PointerUserData, SeatGlobalData, SeatUserData, TouchUserData, WaylandFocus,
};

use crate::app::App;
use crate::xkb;

/// From this version of `wl_seat` on a program knows that it may not write to the layout.
const NEW: u32 = 7;

/// The keyboards of programs that are older.
#[derive(Debug, Default)]
pub struct Old {
    layout: Option<SealedFile>,
    repeat: (i32, i32),
    all: Vec<WlKeyboard>,
}

/// One of them.
#[derive(Debug)]
pub struct OldKeyboard;

/// The surface with the keys.
#[derive(Clone, Debug, PartialEq)]
pub struct Focus(pub WlSurface);

impl Old {
    /// The keyboard is another one from now on.
    pub fn has(&mut self, layout: &str, repeat: (i32, i32)) -> io::Result<()> {
        let layout = CString::new(layout)?;
        let file = SealedFile::with_content(c"keyboard", &layout)?;
        (self.layout, self.repeat) = (Some(file), repeat);
        for keyboard in &self.all {
            self.greets(keyboard);
        }
        Ok(())
    }

    fn greets(&self, keyboard: &WlKeyboard) {
        if let Some(layout) = &self.layout {
            let size = u32::try_from(layout.size()).expect("it is short");
            keyboard.keymap(KeymapFormat::XkbV1, layout.as_fd(), size);
        }
        let (rate, delay) = self.repeat;
        if keyboard.version() >= wl_keyboard::EVT_REPEAT_INFO_SINCE {
            keyboard.repeat_info(rate, delay);
        }
    }

    fn of(&self, surface: &WlSurface) -> impl Iterator<Item = &WlKeyboard> {
        let of = surface.id();
        let all = self.all.iter();
        all.filter(move |keyboard| keyboard.id().same_client_as(&of))
    }
}

fn held(keys: impl Iterator<Item = u32>) -> Vec<u8> {
    keys.flat_map(|key| (key - xkb::FIRST).to_ne_bytes())
        .collect()
}

fn tell(keyboard: &WlKeyboard, held: SerializedMods, serial: Serial) {
    let (depressed, latched, locked) = (held.depressed, held.latched, held.locked);
    keyboard.modifiers(
        serial.into(),
        depressed,
        latched,
        locked,
        held.layout_effective,
    );
}

impl App {
    fn has_old_keyboard(&mut self, keyboard: WlKeyboard) {
        self.old.greets(&keyboard);
        let seat = self.seat.get_keyboard().expect("it has one");
        let focus = seat.current_focus().map(|Focus(surface)| surface);
        if let Some(surface) = focus.filter(|focus| focus.client() == keyboard.client()) {
            let serial = SERIAL_COUNTER.next_serial();
            let keys = held(seat.pressed_keys().into_iter().map(|key| key.raw()));
            keyboard.enter(serial.into(), &surface, keys);
            tell(&keyboard, seat.modifier_state().serialized, serial);
        }
        self.old.all.push(keyboard);
    }

    /// What is held means something else with another layout.
    pub fn tell_held(&self) {
        let seat = self.seat.get_keyboard().expect("it has one");
        if let Some(Focus(surface)) = seat.current_focus() {
            for keyboard in self.old.of(&surface) {
                let serial = SERIAL_COUNTER.next_serial();
                tell(keyboard, seat.modifier_state().serialized, serial);
            }
        }
    }
}

impl IsAlive for Focus {
    fn alive(&self) -> bool {
        self.0.alive()
    }
}

impl WaylandFocus for Focus {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        Some(Cow::Borrowed(&self.0))
    }
}

impl KeyboardTarget<App> for Focus {
    fn enter(&self, seat: &Seat<App>, app: &mut App, keys: Vec<KeysymHandle<'_>>, serial: Serial) {
        for keyboard in app.old.of(&self.0) {
            let keys = held(keys.iter().map(|key| key.raw_code().raw()));
            keyboard.enter(serial.into(), &self.0, keys);
        }
        KeyboardTarget::enter(&self.0, seat, app, keys, serial);
    }

    fn leave(&self, seat: &Seat<App>, app: &mut App, serial: Serial) {
        for keyboard in app.old.of(&self.0) {
            keyboard.leave(serial.into(), &self.0);
        }
        KeyboardTarget::leave(&self.0, seat, app, serial);
    }

    fn key(
        &self,
        seat: &Seat<App>,
        app: &mut App,
        key: KeysymHandle<'_>,
        state: Pressed,
        serial: Serial,
        time: u32,
    ) {
        let code = key.raw_code().raw() - xkb::FIRST;
        for keyboard in app.old.of(&self.0) {
            keyboard.key(serial.into(), time, code, KeyState::from(state));
        }
        KeyboardTarget::key(&self.0, seat, app, key, state, serial, time);
    }

    fn modifiers(
        &self,
        seat: &Seat<App>,
        app: &mut App,
        modifiers: ModifiersState,
        serial: Serial,
    ) {
        for keyboard in app.old.of(&self.0) {
            tell(keyboard, modifiers.serialized, serial);
        }
        KeyboardTarget::modifiers(&self.0, seat, app, modifiers, serial);
    }
}

impl Dispatch<WlSeat, SeatUserData<App>> for App {
    fn request(
        app: &mut App,
        client: &Client,
        seat: &WlSeat,
        request: wl_seat::Request,
        data: &SeatUserData<App>,
        display: &DisplayHandle,
        init: &mut DataInit<'_, App>,
    ) {
        match request {
            wl_seat::Request::GetKeyboard { id } if seat.version() < NEW => {
                let keyboard = init.init(id, OldKeyboard);
                app.has_old_keyboard(keyboard);
            }
            request => <SeatState<App> as Dispatch<_, _, App>>::request(
                app, client, seat, request, data, display, init,
            ),
        }
    }
}

impl Dispatch<WlKeyboard, OldKeyboard> for App {
    /// It can only be let go.
    fn request(
        _: &mut App,
        _: &Client,
        _: &WlKeyboard,
        _: wl_keyboard::Request,
        _: &OldKeyboard,
        _: &DisplayHandle,
        _: &mut DataInit<'_, App>,
    ) {
    }

    fn destroyed(app: &mut App, _: ClientId, keyboard: &WlKeyboard, _: &OldKeyboard) {
        app.old.all.retain(|one| one != keyboard);
    }
}

// The rest of `delegate_seat!`.
delegate_global_dispatch!(App: [WlSeat: SeatGlobalData<App>] => SeatState<App>);
delegate_dispatch!(App: [WlPointer: PointerUserData<App>] => SeatState<App>);
delegate_dispatch!(App: [WlKeyboard: KeyboardUserData<App>] => SeatState<App>);
delegate_dispatch!(App: [WlTouch: TouchUserData<App>] => SeatState<App>);
