//! The state of it all, and what programs ask of it.

use std::os::fd::OwnedFd;
use std::path::Path;
use std::time::{Duration, Instant};

use hidecore_desktop::picture::{self, PIXEL};
use hidecore_desktop::wire::BYTES;
use hidecore_desktop::{Cursor, Edge, Screen, Size, TEXT, WINDOWS, Window as Facts, Wish};
use smithay::input::keyboard::XkbConfig;
use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData, MotionEvent};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as Bar;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::{
    ResizeEdge, State, WmCapabilities,
};
use smithay::reexports::wayland_server::backend::{
    ClientData, ClientId, DisconnectReason, GlobalId,
};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_callback::WlCallback;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_shm::WlShm;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, DisplayHandle, Resource};
use smithay::utils::{SERIAL_COUNTER, Serial, Transform};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    CompositorClientState, CompositorHandler, CompositorState, get_parent, send_surface_state,
    with_states, with_surface_tree_downward, TraversalAction,
};
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::output::{OutputHandler, OutputManagerState};
use smithay::wayland::selection::{SelectionHandler, SelectionSource, SelectionTarget};
use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
};
use smithay::wayland::shell::xdg::decoration::{XdgDecorationHandler, XdgDecorationState};
use smithay::wayland::shell::xdg::{
    Configure, PopupSurface, PositionerState, SurfaceCachedState, ToplevelSurface, XdgShellHandler,
    XdgShellState, XdgToplevelSurfaceData,
};
use smithay::wayland::tablet_manager::TabletSeatHandler;
use smithay::wayland::viewporter::ViewporterState;
use smithay::{
    delegate_compositor, delegate_cursor_shape, delegate_data_device, delegate_output,
    delegate_viewporter, delegate_xdg_decoration, delegate_xdg_shell,
};

use crate::clipboard::{Clipboard, Offer};
use crate::keys::{Focus, Old};
use crate::limits::{OWN_WINDOWS, Room, Taken, throw_out};
use crate::surface;
use crate::window::{self, Role, Window};
use crate::{menu, xkb};

pub struct App {
    pub display: DisplayHandle,
    compositor: CompositorState,
    shell: XdgShellState,
    seats: SeatState<App>,
    selection: DataDeviceState,
    pub seat: Seat<App>,
    pub screens: Vec<(Output, GlobalId, Screen)>,
    pub windows: Vec<Window>,
    /// The number that the last window had.
    last: u32,
    /// Windows that the screen knows and that are no more.
    pub gone: Vec<u32>,
    /// The window that the pointer is in.
    pub over: Option<u32>,
    /// Where it was last, from which window's top left.
    pub last_at: Option<(u32, (f64, f64))>,
    /// The window that the screen says the keys go to. If a menu is open they go to that.
    pub focused: Option<u32>,
    /// The menus that have the keys and the mouse until they are closed, each opened from the one before.
    pub menus: Vec<u32>,
    pub clipboard: Clipboard,
    pub old: Old,
    cursor: CursorImageStatus,
    /// Programs that drew something nobody can see a difference of: they may go on when the screen
    /// would have shown a picture.
    waiting: Vec<WlCallback>,
    pub tick: Option<Instant>,
    started: Instant,
    room: Room,
}

/// What is kept of each program.
pub struct Program {
    machine: Option<String>,
    state: CompositorClientState,
    pub taken: Taken,
}

impl Program {
    pub fn new(machine: Option<String>) -> Self {
        Self {
            machine,
            state: CompositorClientState::default(),
            taken: Taken::default(),
        }
    }
}

pub fn program(client: &Client) -> &Program {
    client.get_data().expect("each is made with one")
}

impl ClientData for Program {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

impl App {
    /// `layouts` is the folder that `XKB_CONFIG_ROOT` names.
    pub fn new(display: &DisplayHandle, layouts: &Path, room: Room) -> Result<Self, String> {
        let failed = |error: &dyn std::fmt::Display| format!("the keyboard: {error}");
        xkb::write_empty(layouts).map_err(|error| failed(&error))?;
        let mut seats = SeatState::new();
        let mut seat = seats.new_wl_seat(display, "seat0");
        let none = XkbConfig {
            rules: "evdev",
            model: "none",
            layout: "none",
            variant: "",
            options: None,
        };
        seat.add_keyboard(none, 400, 30)
            .map_err(|error| failed(&error))?;
        seat.add_pointer();
        display.create_global::<Self, WlShm, ()>(1, ());
        // They live in the display.
        let _ = OutputManagerState::new_with_xdg_output::<Self>(display);
        let _ = XdgDecorationState::new::<Self>(display);
        let _ = CursorShapeManagerState::new::<Self>(display);
        let _ = ViewporterState::new::<Self>(display);
        let can = [
            WmCapabilities::Fullscreen,
            WmCapabilities::Maximize,
            WmCapabilities::Minimize,
        ];
        Ok(Self {
            display: display.clone(),
            compositor: CompositorState::new_v6::<Self>(display),
            shell: XdgShellState::new_with_capabilities::<Self>(display, can),
            seats,
            selection: DataDeviceState::new::<Self>(display),
            seat,
            screens: Vec::new(),
            windows: Vec::new(),
            last: 0,
            gone: Vec::new(),
            over: None,
            last_at: None,
            focused: None,
            menus: Vec::new(),
            clipboard: Clipboard::default(),
            old: Old::default(),
            cursor: CursorImageStatus::default_named(),
            waiting: Vec::new(),
            tick: None,
            started: Instant::now(),
            room,
        })
    }

    /// Milliseconds, as programs count them.
    pub fn now(&self) -> u32 {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "it begins anew after 49 days"
        )]
        let now = self.started.elapsed().as_millis() as u32;
        now
    }

    pub fn window(&mut self, number: u32) -> Option<&mut Window> {
        let mut windows = self.windows.iter_mut();
        windows.find(|window| window.facts.window == number)
    }

    pub fn window_of(&mut self, surface: &WlSurface) -> Option<&mut Window> {
        let mut windows = self.windows.iter_mut();
        windows.find(|window| window.surface() == surface)
    }

    /// Programs may draw their next picture.
    pub fn draw_on(&self, callbacks: Vec<WlCallback>) {
        let now = self.now();
        for callback in callbacks {
            callback.done(now);
        }
    }

    /// The same once the screen would have shown one.
    pub fn draw_on_later(&mut self, mut callbacks: Vec<WlCallback>) {
        if callbacks.is_empty() {
            return;
        }
        self.waiting.append(&mut callbacks);
        let rate = self
            .screens
            .first()
            .map_or(60, |(_, _, screen)| screen.rate);
        let next = Instant::now() + Duration::from_secs(1) / rate.clamp(1, 1000);
        self.tick.get_or_insert(next);
    }

    pub fn tick(&mut self) {
        if self.tick.is_some_and(|tick| tick <= Instant::now()) {
            self.tick = None;
            let waiting = std::mem::take(&mut self.waiting);
            self.draw_on(waiting);
        }
    }

    pub fn set_screens(&mut self, screens: &[Screen]) {
        // Those that are there become the new ones. A program can end if it sees none for a moment,
        // and xwayland-satellite does.
        let mut old = std::mem::take(&mut self.screens).into_iter();
        let mut x = 0;
        for (number, screen) in (1..).zip(screens) {
            let about = PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "hideCore".to_owned(),
                model: "screen".to_owned(),
            };
            let (output, global) = match old.next() {
                Some((output, global, _)) => (output, Some(global)),
                None => (Output::new(format!("screen-{number}"), about), None),
            };
            let scale = scale(screen.scale);
            let [width, height] = [screen.size.width, screen.size.height].map(points);
            let mode = Mode {
                size: (width * scale, height * scale).into(),
                refresh: i32::try_from(screen.rate.min(1000)).expect("short") * 1000,
            };
            let at = (x, 0).into();
            let as_is = Some(Transform::Normal);
            for old in output.modes().into_iter().filter(|old| *old != mode) {
                output.delete_mode(old);
            }
            output.change_current_state(Some(mode), as_is, Some(Scale::Integer(scale)), Some(at));
            output.set_preferred(mode);
            let global = global.unwrap_or_else(|| output.create_global::<Self>(&self.display));
            self.screens.push((output, global, *screen));
            x += width;
        }
        for (output, global, _) in old {
            for window in &self.windows {
                output.leave(window.surface());
            }
            self.display.remove_global::<Self>(global);
        }
        let first = self
            .screens
            .first()
            .map_or(1, |(_, _, screen)| scale(screen.scale));
        let surfaces = self.windows.iter().map(|window| window.surface().clone());
        for surface in surfaces.collect::<Vec<_>>() {
            self.show_scale(&surface, first);
        }
    }

    /// Tells the program for how many pixels a point it has to draw.
    pub fn show_scale(&mut self, surface: &WlSurface, wanted: i32) {
        if let Some(window) = self.window_of(surface) {
            window.scale = wanted;
        }
        with_surface_tree_downward(
            surface,
            (),
            |_, _, ()| TraversalAction::DoChildren(()),
            |surface, data, ()| send_surface_state(surface, data, wanted, Transform::Normal),
            |_, _, ()| true,
        );
        let on = |screen: &Screen| scale(screen.scale) == wanted;
        let chosen = self.screens.iter().position(|(_, _, screen)| on(screen));
        for (number, (output, _, _)) in self.screens.iter().enumerate() {
            if number == chosen.unwrap_or(0) {
                output.enter(surface);
            }
        }
        for (number, (output, _, _)) in self.screens.iter().enumerate() {
            if number != chosen.unwrap_or(0) {
                output.leave(surface);
            }
        }
    }

    /// `false`: there are too many already.
    fn has_new(&mut self, role: Role) -> bool {
        let mut window = Window::new(
            role,
            Facts {
                window: self.last + 1,
                machine: None,
                program: String::new(),
                title: String::new(),
                parent: None,
                is_menu: false,
                has_own_bar: true,
                least: None,
                most: None,
            },
        );
        let client = window.surface().client();
        let own = self.windows.iter();
        let own = own.filter(|window| window.surface().client() == client);
        if self.windows.len() >= WINDOWS || own.count() >= OWN_WINDOWS {
            return false;
        }
        let program = client.as_ref().and_then(Client::get_data::<Program>);
        window.facts.machine = program.and_then(|program| program.machine.clone());
        self.last += 1;
        self.windows.push(window);
        true
    }

    /// The window is not there anymore, though its program may show it again: as a new one.
    pub fn end(&mut self, position: usize) {
        let number = self.windows[position].facts.window;
        self.closes_menus_of(number);
        self.leaves(position);
        let window = &mut self.windows[position];
        let known = window.known;
        let mut callbacks = window.forget_screen();
        callbacks.append(&mut window.callbacks);
        window.cursor = None;
        window.wishes.clear();
        window.layout = window::Layout::default();
        window.is_ready = false;
        window.room = None;
        window.share = None;
        window.facts.window = self.last + 1;
        if known {
            self.gone.push(number);
        }
        self.last += 1;
        if self.over == Some(number) {
            self.over = None;
        }
        // The screen's side has yet to hear of it. Until then its program could paste.
        if self.focused == Some(number) {
            self.focused = None;
            self.direct_keys();
        }
        self.draw_on_later(callbacks);
        if self.menus.contains(&number) {
            self.menus.retain(|menu| *menu != number);
            self.direct_keys();
        }
    }

    /// Notes how the pointer looks, for the window that it is in.
    pub fn show_cursor(&mut self) {
        let cursor = match &self.cursor {
            CursorImageStatus::Hidden => Some((Cursor::Hidden, Vec::new())),
            CursorImageStatus::Named(icon) => Some((named(icon.name()), Vec::new())),
            CursorImageStatus::Surface(surface) => picture_of(surface),
        };
        let over = self.over.and_then(|over| self.window(over));
        if let (Some(cursor), Some(window)) = (cursor, over) {
            window.cursor = Some(cursor);
        }
    }

    /// What the program says of the window besides its picture.
    fn learn(&mut self, toplevel: &ToplevelSurface) {
        let surface = toplevel.wl_surface();
        let (title, program, least, most) = with_states(surface, |data| {
            let said = data.data_map.get::<XdgToplevelSurfaceData>();
            let said = said
                .expect("it is a window")
                .lock()
                .expect("never poisoned");
            let mut state = data.cached_state.get::<SurfaceCachedState>();
            let state = state.current();
            let limit = |limit: smithay::utils::Size<i32, smithay::utils::Logical>| {
                (limit.w > 0 || limit.h > 0).then(|| Size {
                    width: u32::try_from(limit.w).unwrap_or(0),
                    height: u32::try_from(limit.h).unwrap_or(0),
                })
            };
            (
                text(said.title.as_deref()),
                text(said.app_id.as_deref()),
                limit(state.min_size),
                limit(state.max_size),
            )
        });
        let parent = toplevel.parent().and_then(|parent| {
            let parent = self.window_of(&parent)?.facts.window;
            Some(parent)
        });
        let Some(window) = self.window_of(surface) else {
            return;
        };
        let facts = Facts {
            title,
            program,
            least,
            most,
            // A later one never carries an earlier one: so there are no circles.
            parent: parent.filter(|parent| *parent < window.facts.window),
            ..window.facts.clone()
        };
        if facts != window.facts {
            window.facts = facts;
            window.told = false;
        }
    }

    fn set_bar(&mut self, toplevel: &ToplevelSurface, bar: Bar) {
        toplevel.with_pending_state(|state| state.decoration_mode = Some(bar));
        if toplevel.is_initial_configure_sent() {
            let serial = toplevel.send_pending_configure();
            // The screen did not ask for it: its last question stays the last one.
            if let (Some(serial), Some(window)) = (serial, self.window_of(toplevel.wl_surface())) {
                let last = window.asked.back().map(|(_, number)| *number);
                if let Some(last) = last {
                    window.asked.push_back((serial, last));
                }
            }
        }
        if let Some(window) = self.window_of(toplevel.wl_surface()) {
            window.facts.has_own_bar = bar != Bar::ServerSide;
            window.told = false;
        }
    }

    fn wish(&mut self, toplevel: &ToplevelSurface, wish: Wish) {
        if let Some(window) = self.window_of(toplevel.wl_surface()) {
            window.wish(wish);
        }
    }

    /// The user pulls at a window, and the screen follows from here on. Only who was pressed may ask
    /// for it.
    fn pull(&mut self, toplevel: &ToplevelSurface, wish: Wish) {
        let pointer = self.seat.get_pointer().expect("it has one");
        let pressed = pointer.grab_start_data().and_then(|start| start.focus);
        let client = toplevel.wl_surface().client();
        if client.is_none() || pressed.and_then(|(surface, _)| surface.client()) != client {
            return;
        }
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
        self.wish(toplevel, wish);
    }
}

fn named(name: &str) -> Cursor {
    Cursor::Named {
        name: name.to_owned(),
    }
}

/// A cursor that a program draws itself. `None`: it has not drawn it yet.
fn picture_of(surface: &WlSurface) -> Option<(Cursor, Vec<u8>)> {
    if !surface.is_alive() {
        return Some((named("default"), Vec::new()));
    }
    with_states(surface, |data| {
        let hotspot = data.data_map.get::<CursorImageSurfaceData>();
        let hotspot = hotspot.map(|cursor| cursor.lock().expect("never poisoned").hotspot);
        let drawn = surface::drawn(data);
        if drawn.pixels.is_empty() {
            return None;
        }
        if drawn.pixels.len() > BYTES {
            return Some((named("default"), Vec::new()));
        }
        let short = |length: i32| u32::try_from(length).unwrap_or(0);
        let (width, height) = (short(drawn.width), short(drawn.height));
        let mut bytes = Vec::new();
        let stride = width as usize * PIXEL;
        let part = picture::pack(&drawn.pixels, stride, [0, 0, width, height], &mut bytes);
        let (x, y) = hotspot.map_or((0, 0), Into::into);
        let points = |at: i32, most: u32| short(at.saturating_mul(drawn.scale())).min(most - 1);
        let cursor = Cursor::Picture {
            width,
            height,
            scale: short(drawn.scale()),
            x: points(x, width),
            y: points(y, height),
            packed: part.packed,
        };
        Some((cursor, bytes))
    })
}

/// A program's text as the screen may show it.
fn text(said: Option<&str>) -> String {
    let mut text = String::new();
    for sign in said
        .unwrap_or_default()
        .chars()
        .filter(|sign| !sign.is_control())
    {
        if text.len() + sign.len_utf8() > TEXT {
            break;
        }
        text.push(sign);
    }
    text
}

pub fn scale(said: u32) -> i32 {
    i32::try_from(said.clamp(1, 4)).expect("short")
}

pub fn points(said: u32) -> i32 {
    i32::try_from(said.clamp(1, hidecore_desktop::SIDE)).expect("short")
}

impl CompositorHandler for App {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &program(client).state
    }

    fn commit(&mut self, surface: &WlSurface) {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        let Some(client) = surface.client() else {
            return;
        };
        let taken = &program(&client).taken;
        const FULL: &str = "no room for its pictures";
        let Some(news) = surface::read(&root, taken, &self.room) else {
            throw_out(&client, &self.display, FULL);
            return;
        };
        if matches!(&self.cursor, CursorImageStatus::Surface(cursor) if *cursor == root) {
            self.draw_on_later(news.callbacks);
            if !news.drawn.is_empty() {
                self.show_cursor();
            }
            return;
        }
        let place = |window: &Window| *window.surface() == root;
        let Some(position) = self.windows.iter().position(place) else {
            self.draw_on_later(news.callbacks);
            return;
        };
        if self.windows[position].is_dismissed {
            self.draw_on_later(news.callbacks);
            return;
        }
        match self.windows[position].role.clone() {
            Role::Window(toplevel) => {
                self.learn(&toplevel);
                if !toplevel.is_initial_configure_sent() {
                    let screen = self.screens.first().map(|(_, _, screen)| *screen);
                    if let Some(screen) = screen {
                        let bounds = (points(screen.size.width), points(screen.size.height));
                        toplevel.with_pending_state(|state| state.bounds = Some(bounds.into()));
                        self.show_scale(&root, scale(screen.scale));
                    }
                    toplevel.send_configure();
                    self.windows[position].is_ready = true;
                }
            }
            Role::Menu(popup) if !popup.is_initial_configure_sent() => {
                self.opens(position, &popup);
                if self.windows[position].is_dismissed {
                    self.draw_on_later(news.callbacks);
                    return;
                }
            }
            Role::Menu(_) => {}
        }
        let geometry = with_states(&root, |data| {
            let mut state = data.cached_state.get::<SurfaceCachedState>();
            let geometry = state.current().geometry;
            geometry.map(|at| surface::rect_of(at.loc.into(), at.size.into()))
        });
        let mut layout = window::layout(&root, geometry);
        let window = &mut self.windows[position];
        layout.place = window.popup().map(menu::place);
        let was_shown = window.is_shown();
        if (layout.width, layout.height) != (window.layout.width, window.layout.height) {
            let long = |side: i32| usize::try_from(side).unwrap_or(0);
            window.share = None;
            window.share =
                taken.picture(long(layout.width) * long(layout.height) * PIXEL, &self.room);
            if window.share.is_none() {
                throw_out(&client, &self.display, FULL);
                return;
            }
        }
        window.commit(layout, &news.drawn);
        window.callbacks.extend(news.callbacks);
        if !window.is_shown() {
            let callbacks = std::mem::take(&mut window.callbacks);
            self.draw_on_later(callbacks);
            if was_shown {
                match &self.windows[position].role {
                    Role::Window(toplevel) => toplevel.reset_initial_configure_sent(),
                    Role::Menu(popup) => popup.reset_initial_configure_sent(),
                }
                self.end(position);
            }
        }
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        let Some(client) = surface.client() else {
            return;
        };
        match program(&client).taken.surface() {
            // It goes with the surface.
            Some(share) => with_states(surface, |data| {
                data.data_map.insert_if_missing_threadsafe(|| share);
            }),
            None => throw_out(&client, &self.display, "too many surfaces"),
        }
    }

    fn new_subsurface(&mut self, surface: &WlSurface, _: &WlSurface) {
        let first = self.screens.first();
        let scale = first.map_or(1, |(_, _, screen)| scale(screen.scale));
        with_states(surface, |data| {
            send_surface_state(surface, data, scale, Transform::Normal);
        });
    }

    fn destroyed(&mut self, surface: &WlSurface) {
        let has = |window: &Window| {
            let mut pieces = window.layout.pieces.iter();
            window.surface() != surface && pieces.any(|piece| piece.surface == *surface)
        };
        for window in self.windows.iter_mut().filter(|window| has(window)) {
            let mut layout = window.layout.clone();
            layout.pieces.retain(|piece| piece.surface != *surface);
            window.commit(layout, &[]);
        }
    }
}

impl BufferHandler for App {
    fn buffer_destroyed(&mut self, _: &WlBuffer) {}
}

impl XdgShellHandler for App {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.shell
    }

    fn new_toplevel(&mut self, toplevel: ToplevelSurface) {
        if !self.has_new(Role::Window(toplevel.clone())) {
            toplevel.send_close();
        }
    }

    fn new_popup(&mut self, popup: PopupSurface, _: PositionerState) {
        let parent = popup.get_parent_surface();
        let parent = parent.and_then(|parent| Some(self.window_of(&parent)?.facts.window));
        if parent.is_none() || !self.has_new(Role::Menu(popup.clone())) {
            popup.send_popup_done();
            return;
        }
        let facts = &mut self.windows.last_mut().expect("just made").facts;
        (facts.parent, facts.is_menu) = (parent, true);
    }

    fn grab(&mut self, popup: PopupSurface, _: WlSeat, _: Serial) {
        self.holds(&popup);
    }

    fn reposition_request(&mut self, popup: PopupSurface, to: PositionerState, token: u32) {
        self.places_anew(&popup, to, token);
    }

    fn popup_destroyed(&mut self, popup: PopupSurface) {
        let place = |window: &Window| window.popup() == Some(&popup);
        if let Some(position) = self.windows.iter().position(place) {
            self.end(position);
            self.windows.remove(position);
        }
    }

    fn move_request(&mut self, toplevel: ToplevelSurface, _: WlSeat, _: Serial) {
        self.pull(&toplevel, Wish::Move);
    }

    fn resize_request(
        &mut self,
        toplevel: ToplevelSurface,
        _: WlSeat,
        _: Serial,
        edges: ResizeEdge,
    ) {
        let edge = match edges {
            ResizeEdge::Top => Edge::Top,
            ResizeEdge::Bottom => Edge::Bottom,
            ResizeEdge::Left => Edge::Left,
            ResizeEdge::Right => Edge::Right,
            ResizeEdge::TopLeft => Edge::TopLeft,
            ResizeEdge::TopRight => Edge::TopRight,
            ResizeEdge::BottomLeft => Edge::BottomLeft,
            ResizeEdge::BottomRight => Edge::BottomRight,
            _ => return,
        };
        self.pull(&toplevel, Wish::Resize { edge });
    }

    fn maximize_request(&mut self, toplevel: ToplevelSurface) {
        self.wish(&toplevel, Wish::Maximize { on: true });
    }

    fn unmaximize_request(&mut self, toplevel: ToplevelSurface) {
        self.wish(&toplevel, Wish::Maximize { on: false });
    }

    fn fullscreen_request(&mut self, toplevel: ToplevelSurface, _: Option<WlOutput>) {
        self.wish(&toplevel, Wish::Fullscreen { on: true });
    }

    fn unfullscreen_request(&mut self, toplevel: ToplevelSurface) {
        self.wish(&toplevel, Wish::Fullscreen { on: false });
    }

    fn minimize_request(&mut self, toplevel: ToplevelSurface) {
        self.wish(&toplevel, Wish::Minimize);
    }

    fn ack_configure(&mut self, surface: WlSurface, configure: Configure) {
        let serial = match configure {
            Configure::Toplevel(seen) => seen.serial,
            Configure::Popup(seen) => seen.serial,
        };
        if let Some(window) = self.window_of(&surface) {
            window.ack(serial);
        }
    }

    fn toplevel_destroyed(&mut self, toplevel: ToplevelSurface) {
        let place = |window: &Window| window.toplevel() == Some(&toplevel);
        if let Some(position) = self.windows.iter().position(place) {
            self.end(position);
            self.windows.remove(position);
        }
    }

    fn app_id_changed(&mut self, toplevel: ToplevelSurface) {
        self.learn(&toplevel);
    }

    fn title_changed(&mut self, toplevel: ToplevelSurface) {
        self.learn(&toplevel);
    }

    fn parent_changed(&mut self, toplevel: ToplevelSurface) {
        self.learn(&toplevel);
    }
}

impl XdgDecorationHandler for App {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        self.set_bar(&toplevel, Bar::ServerSide);
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: Bar) {
        self.set_bar(&toplevel, mode);
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        self.set_bar(&toplevel, Bar::ServerSide);
    }
}

impl SeatHandler for App {
    type KeyboardFocus = Focus;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seats
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&Focus>) {
        self.may_paste(seat, focused.and_then(|Focus(surface)| surface.client()));
    }

    fn cursor_image(&mut self, _: &Seat<Self>, image: CursorImageStatus) {
        self.cursor = image;
        self.show_cursor();
    }
}

impl TabletSeatHandler for App {}

impl SelectionHandler for App {
    type SelectionUserData = Offer;

    fn new_selection(
        &mut self,
        target: SelectionTarget,
        source: Option<SelectionSource>,
        _: Seat<Self>,
    ) {
        if target == SelectionTarget::Clipboard {
            let kinds = source.map(|source| source.mime_types());
            self.clipboard.is_copied(&kinds.unwrap_or_default());
        }
    }

    fn send_selection(
        &mut self,
        _: SelectionTarget,
        _: String,
        to: OwnedFd,
        _: Seat<Self>,
        offer: &Offer,
    ) {
        self.clipboard.pastes(*offer, to);
    }
}

impl DataDeviceHandler for App {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.selection
    }
}

impl ClientDndGrabHandler for App {}
impl ServerDndGrabHandler for App {}
impl OutputHandler for App {}

delegate_compositor!(App);
delegate_xdg_shell!(App);
delegate_xdg_decoration!(App);
delegate_cursor_shape!(App);
delegate_data_device!(App);
delegate_output!(App);
delegate_viewporter!(App);

/// Whether the window is asked to be so.
pub fn states(toplevel: &ToplevelSurface, wanted: [(State, bool); 4], size: Option<Size>) {
    toplevel.with_pending_state(|pending| {
        for (state, on) in wanted {
            if on {
                pending.states.set(state);
            } else {
                pending.states.unset(state);
            }
        }
        pending.size = size.map(|size| (points(size.width), points(size.height)).into());
    });
}
