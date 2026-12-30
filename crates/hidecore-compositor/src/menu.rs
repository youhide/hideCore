//! Menus, and what else a program opens on a window for a short while: where they are, who has the
//! keys and the mouse while one is open, and when they are closed.

use std::collections::HashMap;

use hidecore_desktop::{FAR, Place, Room};
use smithay::input::pointer::MotionEvent;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_popup;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Rectangle, SERIAL_COUNTER};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::{PopupSurface, PositionerState, XdgPopupSurfaceData};

use crate::app::{App, points};
use crate::keys::Focus;
use crate::surface;
use crate::window::Window;

/// Menus that may be opened from one another.
const DEEP: usize = 16;

/// Where a menu's program has it, as of its last commit.
pub fn place(popup: &PopupSurface) -> Place {
    with_states(popup.wl_surface(), |data| {
        let said = data.data_map.get::<XdgPopupSurfaceData>();
        let said = said.expect("it is a menu").lock().expect("never poisoned");
        let at = said.current.geometry.loc;
        Place {
            x: at.x.clamp(-FAR, FAR),
            y: at.y.clamp(-FAR, FAR),
        }
    })
}

impl App {
    /// The windows that this one was opened from, itself first.
    fn line(&self, number: u32) -> Vec<u32> {
        let mut line = Vec::new();
        let mut next = Some(number);
        while let Some(number) = next {
            let mut windows = self.windows.iter();
            let Some(window) = windows.find(|window| window.facts.window == number) else {
                break;
            };
            line.push(number);
            next = window.facts.parent.filter(|_| window.facts.is_menu);
        }
        line
    }

    /// The window that all of it was opened from.
    pub fn root(&self, number: u32) -> Option<u32> {
        self.line(number).last().copied()
    }

    /// Of each window that is shown the one that it was opened from, which is itself if it is no menu,
    /// and how far from that one's top left it is.
    fn places(&self) -> HashMap<u32, (u32, (i32, i32))> {
        let shown = self.windows.iter().filter(|window| window.is_shown());
        let mut shown: Vec<&Window> = shown.collect();
        // Whatever is opened from another has the higher number.
        shown.sort_unstable_by_key(|window| window.facts.window);
        let mut places = HashMap::new();
        for window in shown {
            let number = window.facts.window;
            let Some(place) = window.layout.place else {
                places.insert(number, (number, (0, 0)));
                continue;
            };
            let parent = window.facts.parent.and_then(|parent| places.get(&parent));
            if let Some((root, (x, y))) = parent.copied() {
                places.insert(number, (root, (x + place.x, y + place.y)));
            }
        }
        places
    }

    /// The surface at a point of a window, or of what is open on that, and where the surface begins,
    /// with the point: both from the top left of the window that all was opened from.
    #[allow(clippy::type_complexity, reason = "it is what the pointer takes")]
    pub fn hit(
        &self,
        number: u32,
        (x, y): (f64, f64),
    ) -> Option<(Option<(WlSurface, (i32, i32))>, (f64, f64))> {
        let places = self.places();
        let (root, (left, top)) = *places.get(&number)?;
        let at = (x + f64::from(left), y + f64::from(top));
        let mut there: Vec<_> = self
            .windows
            .iter()
            .filter_map(|window| {
                let (its, place) = *places.get(&window.facts.window)?;
                (its == root).then_some((window, place))
            })
            .collect();
        // The one that was opened last is the highest.
        there.sort_unstable_by_key(|(window, _)| std::cmp::Reverse(window.facts.window));
        let found = there.into_iter().find_map(|(window, (left, top))| {
            let inside = (at.0 - f64::from(left), at.1 - f64::from(top));
            let layout = &window.layout;
            let scale = f64::from(layout.scale.max(1));
            let is_in = |at: f64, long: i32| at >= 0. && at < f64::from(long) / scale;
            // What a menu draws around itself is cut off.
            if window.facts.is_menu
                && !(is_in(inside.0, layout.width) && is_in(inside.1, layout.height))
            {
                return None;
            }
            let (surface, (x, y)) = surface::hit(window.surface(), layout.origin, inside)?;
            Some((surface, (left.saturating_add(x), top.saturating_add(y))))
        });
        Some((found, at))
    }

    /// Whether these are the same program's as the menus that are open.
    fn is_of_the_menus(&mut self, surface: Option<&WlSurface>) -> bool {
        let Some(menu) = self.menus.last().copied() else {
            return true;
        };
        let own = self.window(menu).and_then(|menu| menu.surface().client());
        own.is_some() && surface.and_then(Resource::client) == own
    }

    /// The pointer goes there, or nowhere: while a menu is open other programs do not hear of it.
    pub fn moves(&mut self, number: u32, at: (f64, f64), time: u32) {
        let Some((found, location)) = self.hit(number, at) else {
            return;
        };
        let found = found.filter(|(surface, _)| self.is_of_the_menus(Some(surface)));
        let focus =
            found.map(|(surface, (left, top))| (surface, (f64::from(left), f64::from(top)).into()));
        let event = MotionEvent {
            location: location.into(),
            serial: SERIAL_COUNTER.next_serial(),
            time,
        };
        let pointer = self.seat.get_pointer().expect("it has one");
        pointer.motion(self, focus, &event);
        self.last_at = Some((number, at));
    }

    /// A button goes down. Whoever presses it elsewhere than in the program that has a menu open closes
    /// that, and is heard where the pointer is. In its own windows the program sees to it.
    pub fn is_pressed(&mut self, time: u32) {
        let pointer = self.seat.get_pointer().expect("it has one");
        if self.is_of_the_menus(pointer.current_focus().as_ref()) {
            return;
        }
        self.closes_menus();
        if let Some((number, at)) = self.last_at
            && self.over == Some(number)
        {
            self.moves(number, at, time);
        }
    }

    /// Those that have the keys and the mouse.
    pub fn closes_menus(&mut self) {
        if let Some(first) = self.menus.first().copied() {
            self.dismiss(first);
        }
    }

    pub fn closes_menus_of(&mut self, number: u32) {
        let own = self.windows.iter().filter(|window| {
            window.facts.is_menu && !window.is_dismissed && window.facts.parent == Some(number)
        });
        for menu in own.map(|menu| menu.facts.window).collect::<Vec<_>>() {
            self.dismiss(menu);
        }
    }

    /// The menu is closed, with all that was opened from it. The screen does not wait for the program.
    pub fn dismiss(&mut self, number: u32) {
        let of = |window: &Window| window.facts.window == number && !window.is_dismissed;
        let Some(position) = self.windows.iter().position(of) else {
            return;
        };
        let Some(popup) = self.windows[position].popup().cloned() else {
            return;
        };
        self.windows[position].is_dismissed = true;
        self.end(position);
        popup.send_popup_done();
    }

    /// The pointer is not over this menu anymore, for the menu is not there.
    pub fn leaves(&mut self, position: usize) {
        let window = &self.windows[position];
        let pointer = self.seat.get_pointer().expect("it has one");
        let is_in = pointer.current_focus().is_some_and(|focus| {
            let mut pieces = window.layout.pieces.iter();
            window.facts.is_menu && pieces.any(|piece| piece.surface == focus)
        });
        if is_in {
            let (serial, time) = (SERIAL_COUNTER.next_serial(), self.now());
            let location = pointer.current_location();
            pointer.unset_grab(self, serial, time);
            let nowhere = MotionEvent {
                location,
                serial,
                time,
            };
            pointer.motion(self, None, &nowhere);
            pointer.frame(self);
        }
    }

    /// Keys go to the menu that was opened last, if the window with the focus has one open.
    pub fn direct_keys(&mut self) {
        let menu = self.menus.last().copied();
        let menu = menu.filter(|menu| self.root(*menu) == self.focused);
        let to = menu.or(self.focused);
        let to = to.and_then(|to| {
            self.window(to)
                .map(|window| Focus(window.surface().clone()))
        });
        let keyboard = self.seat.get_keyboard().expect("it has one");
        let is_none = to.is_none();
        if keyboard.current_focus() != to {
            keyboard.set_focus(self, to, SERIAL_COUNTER.next_serial());
        }
        // Smithay says who has the focus now, and not that nobody has.
        if is_none {
            let seat = self.seat.clone();
            self.may_paste(&seat, None);
        }
    }

    /// The menu wants the keys and the mouse. Only a program that the user is at gets them.
    pub fn holds(&mut self, popup: &PopupSurface) {
        let Some(window) = self.window_of(popup.wl_surface()) else {
            return;
        };
        let number = window.facts.window;
        if window.is_dismissed {
            return;
        }
        if popup.is_initial_configure_sent() {
            let error = "the menu is open already";
            let wrong = xdg_popup::Error::InvalidGrab;
            return popup.xdg_popup().post_error(wrong, error);
        }
        let client = popup.wl_surface().client();
        let users = [self.focused, self.over];
        let is_users = users.into_iter().flatten().any(|used| {
            let used = self.window(used);
            used.is_some_and(|used| used.surface().client() == client)
        });
        if !is_users {
            return self.dismiss(number);
        }
        // Another one that is open is closed, but for those that this one is opened from.
        let line = self.line(number);
        while let Some(last) = self.menus.last().copied()
            && !line.contains(&last)
        {
            self.dismiss(last);
        }
        if self.menus.contains(&number) {
            return;
        }
        self.menus.push(number);
        // The button that opened it may still be down: it is let go over an entry of the menu then.
        let pointer = self.seat.get_pointer().expect("it has one");
        if pointer.is_grabbed() {
            let (serial, time) = (SERIAL_COUNTER.next_serial(), self.now());
            pointer.unset_grab(self, serial, time);
        }
        self.direct_keys();
    }

    /// The program is about to draw a menu, and hears where it is and how large it may be.
    pub fn opens(&mut self, position: usize, popup: &PopupSurface) {
        let window = &self.windows[position];
        let (number, parent) = (window.facts.window, window.facts.parent);
        let parent = parent.and_then(|parent| self.window(parent));
        let parent = parent.filter(|parent| parent.is_shown() && !parent.is_dismissed);
        let Some(scale) = parent.map(|parent| parent.scale) else {
            return self.dismiss(number);
        };
        if self.line(number).len() > DEEP + 1 {
            return self.dismiss(number);
        }
        self.show_scale(popup.wl_surface(), scale);
        let positioner = popup.with_pending_state(|state| state.positioner);
        let geometry = self.fits(number, positioner);
        popup.with_pending_state(|state| state.geometry = geometry);
        // Only one that was sent before is refused.
        let _ = popup.send_configure();
        self.windows[position].is_ready = true;
    }

    /// The program wants its menu to be elsewhere, or of another size.
    pub fn places_anew(&mut self, popup: &PopupSurface, positioner: PositionerState, token: u32) {
        let Some(window) = self.window_of(popup.wl_surface()) else {
            return;
        };
        if window.is_dismissed {
            return;
        }
        let number = window.facts.window;
        let geometry = self.fits(number, positioner);
        popup.with_pending_state(|state| {
            (state.positioner, state.geometry) = (positioner, geometry);
        });
        if popup.is_initial_configure_sent() {
            popup.send_repositioned(token);
        }
    }

    /// Where the menu is, from its parent, so that all of it is on the screen, as far as its program
    /// allows it to be moved for that.
    fn fits(&self, number: u32, positioner: PositionerState) -> Rectangle<i32, Logical> {
        let places = self.places();
        let line = self.line(number);
        let parent = line.get(1).and_then(|parent| places.get(parent));
        let room = parent.and_then(|(root, place)| {
            let mut windows = self.windows.iter();
            let root = windows.find(|window| window.facts.window == *root)?;
            Some((root.room?, *place))
        });
        match room {
            Some((room, (x, y))) => {
                let at = (room.x - x, room.y - y);
                let size = (points(room.width), points(room.height));
                positioner.get_unconstrained_geometry(Rectangle::new(at.into(), size.into()))
            }
            None => positioner.get_geometry(),
        }
    }

    /// The screen has other room for the menus of this window. Some want to be moved for that.
    pub fn has_room(&mut self, number: u32, room: Room) {
        let room = Room {
            x: room.x.clamp(-FAR, FAR),
            y: room.y.clamp(-FAR, FAR),
            ..room
        };
        let Some(window) = self.window(number).filter(|window| !window.facts.is_menu) else {
            return;
        };
        if window.room.replace(room) == Some(room) {
            return;
        }
        let menus = self.windows.iter().filter(|window| window.is_shown());
        let menus = menus.filter_map(|menu| Some((menu.facts.window, menu.popup()?.clone())));
        for (menu, popup) in menus.collect::<Vec<_>>() {
            let positioner = popup.with_pending_state(|state| state.positioner);
            if positioner.reactive && self.root(menu) == Some(number) {
                let geometry = self.fits(menu, positioner);
                popup.with_pending_state(|state| state.geometry = geometry);
                // An old program does not know that menus move.
                let _ = popup.send_pending_configure();
            }
        }
    }
}
