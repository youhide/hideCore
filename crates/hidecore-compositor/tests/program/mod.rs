//! A small program that draws windows, for the tests.

#![allow(dead_code, reason = "each test uses its own part")]

use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;

use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_pointer, wl_region, wl_registry,
    wl_seat, wl_shm, wl_shm_pool, wl_subcompositor, wl_subsurface, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::shell::client::{xdg_popup, xdg_surface, xdg_toplevel, xdg_wm_base};

/// What came from the compositor.
#[derive(Default)]
pub struct Heard {
    compositor: Option<wl_compositor::WlCompositor>,
    subcompositor: Option<wl_subcompositor::WlSubcompositor>,
    shm: Option<wl_shm::WlShm>,
    pub seat: Option<wl_seat::WlSeat>,
    shell: Option<xdg_wm_base::XdgWmBase>,
    /// Serials of what was asked and not yet acknowledged.
    pub asked: Vec<u32>,
    pub size: (i32, i32),
    pub states: Vec<u32>,
    pub scale: i32,
    /// Frame callbacks that came.
    pub frames: u32,
    pub released: u32,
    /// Codes, and whether they went down.
    pub keys: Vec<(u32, bool)>,
    /// Those that were down as the focus came.
    pub held: Vec<u32>,
    pub modifiers: u32,
    pub locked: u32,
    pub has_focus: bool,
    pub at: Option<(f64, f64)>,
    pub buttons: Vec<(u32, bool, u32)>,
    pub scrolled: Vec<(f64, bool)>,
    pub is_closed: bool,
    pub popup_is_done: bool,
}

pub struct Program {
    pub connection: Connection,
    queue: EventQueue<Heard>,
    pub handle: QueueHandle<Heard>,
    pub heard: Heard,
}

pub struct Own {
    pub surface: wl_surface::WlSurface,
    pub shell: xdg_surface::XdgSurface,
    pub toplevel: xdg_toplevel::XdgToplevel,
}

/// Pixels that are shared.
pub struct Memory {
    pub file: OwnedFd,
    pub pool: wl_shm_pool::WlShmPool,
    pub size: i32,
}

impl Program {
    pub fn new(display: &Path) -> Self {
        let stream = UnixStream::connect(display).unwrap();
        let connection = Connection::from_socket(stream).unwrap();
        let queue = connection.new_event_queue();
        let handle = queue.handle();
        connection.display().get_registry(&handle, ());
        let mut program = Self {
            connection,
            queue,
            handle,
            heard: Heard::default(),
        };
        program.talk();
        program
    }

    /// Says all there is to say, and hears the answers to it.
    pub fn talk(&mut self) {
        self.queue.roundtrip(&mut self.heard).unwrap();
    }

    /// The same, for one that the compositor may throw out.
    pub fn try_talk(&mut self) -> bool {
        self.queue.roundtrip(&mut self.heard).is_ok()
    }

    pub fn surface(&self) -> wl_surface::WlSurface {
        let compositor = self.heard.compositor.as_ref().unwrap();
        compositor.create_surface(&self.handle, ())
    }

    pub fn on(
        &self,
        surface: &wl_surface::WlSurface,
        x: i32,
        y: i32,
    ) -> wl_subsurface::WlSubsurface {
        let subcompositor = self.heard.subcompositor.as_ref().unwrap();
        let parent = &surface.clone();
        let own = self.surface();
        let on = subcompositor.get_subsurface(&own, parent, &self.handle, own.clone());
        on.set_position(x, y);
        on
    }

    /// A window that may be drawn from now on.
    pub fn window(&mut self, title: &str) -> Own {
        let surface = self.surface();
        let shell = self.heard.shell.as_ref().unwrap();
        let shell = shell.get_xdg_surface(&surface, &self.handle, ());
        let toplevel = shell.get_toplevel(&self.handle, ());
        toplevel.set_title(title.to_owned());
        toplevel.set_app_id("org.example.Test".to_owned());
        surface.commit();
        self.talk();
        assert!(
            !self.heard.asked.is_empty(),
            "the first question comes at once"
        );
        let own = Own {
            surface,
            shell,
            toplevel,
        };
        self.ack(&own);
        own
    }

    /// One that nothing is asked of.
    pub fn toplevel(&self) -> xdg_toplevel::XdgToplevel {
        let shell = self.heard.shell.as_ref().unwrap();
        let shell = shell.get_xdg_surface(&self.surface(), &self.handle, ());
        shell.get_toplevel(&self.handle, ())
    }

    pub fn ack(&mut self, own: &Own) {
        for serial in self.heard.asked.drain(..) {
            own.shell.ack_configure(serial);
        }
    }

    pub fn popup(&mut self, own: &Own) -> xdg_popup::XdgPopup {
        let shell = self.heard.shell.as_ref().unwrap();
        let place = shell.create_positioner(&self.handle, ());
        place.set_size(10, 10);
        place.set_anchor_rect(0, 0, 1, 1);
        let surface = self.surface();
        let popup = shell.get_xdg_surface(&surface, &self.handle, ());
        let popup = popup.get_popup(Some(&own.shell), &place, &self.handle, ());
        surface.commit();
        popup
    }

    pub fn memory(&self, size: usize) -> Memory {
        let file = memfd_create("test", MemfdFlags::CLOEXEC).unwrap();
        ftruncate(&file, size as u64).unwrap();
        let size = i32::try_from(size).unwrap();
        let shm = self.heard.shm.as_ref().unwrap();
        let pool = shm.create_pool(file.as_fd(), size, &self.handle, ());
        Memory { file, pool, size }
    }

    /// Shares something as if it were memory.
    pub fn share(&self, what: impl AsFd) {
        let shm = self.heard.shm.as_ref().unwrap();
        shm.create_pool(what.as_fd(), 4096, &self.handle, ());
    }

    pub fn buffer(
        &self,
        memory: &Memory,
        (width, height): (i32, i32),
        stride: i32,
    ) -> wl_buffer::WlBuffer {
        let format = wl_shm::Format::Argb8888;
        memory
            .pool
            .create_buffer(0, width, height, stride, format, &self.handle, ())
    }

    /// Shows these pixels on the surface, all of them new, and commits.
    pub fn draw(
        &self,
        surface: &wl_surface::WlSurface,
        (width, height): (i32, i32),
        pixels: &[u8],
    ) {
        let memory = self.memory(pixels.len());
        rustix::io::pwrite(&memory.file, pixels, 0).unwrap();
        let buffer = self.buffer(&memory, (width, height), width * 4);
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, width, height);
        surface.frame(&self.handle, ());
        surface.commit();
        memory.pool.destroy();
        self.connection.flush().unwrap();
    }

    pub fn region(&self, width: i32, height: i32) -> wl_region::WlRegion {
        let compositor = self.heard.compositor.as_ref().unwrap();
        let region = compositor.create_region(&self.handle, ());
        region.add(0, 0, width, height);
        region
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for Heard {
    fn event(
        heard: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name, interface, ..
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "wl_compositor" => heard.compositor = Some(registry.bind(name, 6, handle, ())),
            "wl_subcompositor" => heard.subcompositor = Some(registry.bind(name, 1, handle, ())),
            "wl_shm" => heard.shm = Some(registry.bind(name, 1, handle, ())),
            "xdg_wm_base" => heard.shell = Some(registry.bind(name, 5, handle, ())),
            "wl_seat" => {
                let seat: wl_seat::WlSeat = registry.bind(name, 7, handle, ());
                seat.get_keyboard(handle, ());
                seat.get_pointer(handle, ());
                heard.seat = Some(seat);
            }
            _ => {}
        }
    }
}

macro_rules! hears {
    ($object:ty, $event:pat, $heard:ident => $does:expr) => {
        impl Dispatch<$object, ()> for Heard {
            fn event(
                $heard: &mut Self,
                _: &$object,
                event: <$object as Proxy>::Event,
                (): &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                if let $event = event {
                    $does;
                }
            }
        }
    };
}

hears!(wl_callback::WlCallback, wl_callback::Event::Done { .. }, heard => heard.frames += 1);
hears!(xdg_surface::XdgSurface, xdg_surface::Event::Configure { serial }, heard => heard.asked.push(serial));
hears!(xdg_popup::XdgPopup, xdg_popup::Event::PopupDone, heard => heard.popup_is_done = true);
hears!(wl_surface::WlSurface, wl_surface::Event::PreferredBufferScale { factor }, heard => heard.scale = factor);

impl Dispatch<wl_buffer::WlBuffer, ()> for Heard {
    fn event(
        heard: &mut Self,
        buffer: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            heard.released += 1;
            buffer.destroy();
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Heard {
    fn event(
        _: &mut Self,
        shell: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            shell.pong(serial);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            } => {
                heard.size = (width, height);
                let states = states.as_chunks::<4>().0.iter();
                heard.states = states.map(|state| u32::from_ne_bytes(*state)).collect();
            }
            xdg_toplevel::Event::Close => heard.is_closed = true,
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { keys, .. } => {
                let keys = keys.as_chunks::<4>().0.iter();
                heard.held = keys.map(|key| u32::from_ne_bytes(*key)).collect();
                heard.has_focus = true;
            }
            wl_keyboard::Event::Leave { .. } => heard.has_focus = false,
            wl_keyboard::Event::Key { key, state, .. } => {
                let down = state == WEnum::Value(wl_keyboard::KeyState::Pressed);
                heard.keys.push((key, down));
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_locked,
                ..
            } => (heard.modifiers, heard.locked) = (mods_depressed, mods_locked),
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            }
            | wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => heard.at = Some((surface_x, surface_y)),
            wl_pointer::Event::Leave { .. } => heard.at = None,
            wl_pointer::Event::Button {
                serial,
                button,
                state,
                ..
            } => {
                let down = state == WEnum::Value(wl_pointer::ButtonState::Pressed);
                heard.buttons.push((button, down, serial));
            }
            wl_pointer::Event::Axis { axis, value, .. } => {
                let down = axis == WEnum::Value(wl_pointer::Axis::VerticalScroll);
                heard.scrolled.push((value, down));
            }
            _ => {}
        }
    }
}

delegate_noop!(Heard: ignore wl_compositor::WlCompositor);
delegate_noop!(Heard: ignore wl_subcompositor::WlSubcompositor);
delegate_noop!(Heard: ignore wl_shm::WlShm);
delegate_noop!(Heard: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Heard: ignore wl_region::WlRegion);
delegate_noop!(Heard: ignore wl_seat::WlSeat);
delegate_noop!(Heard: ignore wayland_protocols::xdg::shell::client::xdg_positioner::XdgPositioner);

impl Dispatch<wl_subsurface::WlSubsurface, wl_surface::WlSurface> for Heard {
    fn event(
        _: &mut Self,
        _: &wl_subsurface::WlSubsurface,
        _: wl_subsurface::Event,
        _: &wl_surface::WlSurface,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
