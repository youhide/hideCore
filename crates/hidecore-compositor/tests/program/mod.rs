//! A small program that draws windows, for the tests.

#![allow(dead_code, reason = "each test uses its own part")]

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::path::Path;

use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use wayland_client::backend::ObjectId;
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer,
    wl_data_source, wl_keyboard, wl_output, wl_pointer, wl_region, wl_registry, wl_seat, wl_shm,
    wl_shm_pool, wl_subcompositor, wl_subsurface, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols::xdg::shell::client::{
    xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base,
};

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
    version: u32,
    /// The keyboard's layout, each that it was given.
    pub layouts: Vec<String>,
    /// Menus that were closed.
    pub done: Vec<ObjectId>,
    /// Where each menu is to be, and how large.
    pub places: Vec<[i32; 4]>,
    /// The surfaces with the keys and the mouse.
    pub keys_at: Option<ObjectId>,
    pub mouse_at: Option<ObjectId>,
    pub serial: u32,
    data: Option<wl_data_device_manager::WlDataDeviceManager>,
    pub device: Option<wl_data_device::WlDataDevice>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    pub offer: Option<wl_data_offer::WlDataOffer>,
    /// Of the offers, one after the other.
    pub kinds: Vec<String>,
    /// What it gives if it is asked for what it copied. `None`: it takes the file and says nothing.
    pub copies: Option<Vec<u8>>,
    kept: Vec<OwnedFd>,
    pub lost_clipboard: u32,
    /// The screens that there are, by what the registry calls them, with their size in pixels and
    /// their scale.
    pub screens: BTreeMap<u32, ((i32, i32), i32)>,
    /// How many there were each time that one came or went.
    pub counted: Vec<usize>,
}

pub struct Menu {
    pub surface: wl_surface::WlSurface,
    pub shell: xdg_surface::XdgSurface,
    pub popup: xdg_popup::XdgPopup,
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
        Self::knows(display, 7)
    }

    /// One that knows the seat only up to this version.
    pub fn knows(display: &Path, version: u32) -> Self {
        let stream = UnixStream::connect(display).unwrap();
        let connection = Connection::from_socket(stream).unwrap();
        let queue = connection.new_event_queue();
        let handle = queue.handle();
        connection.display().get_registry(&handle, ());
        let mut program = Self {
            connection,
            queue,
            handle,
            heard: Heard {
                version,
                ..Heard::default()
            },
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

    /// Something of this size that opens down and to the right of a point, and may be put elsewhere.
    pub fn positioner(&self, at: [i32; 2], size: [i32; 2]) -> xdg_positioner::XdgPositioner {
        let shell = self.heard.shell.as_ref().unwrap();
        let place = shell.create_positioner(&self.handle, ());
        place.set_size(size[0], size[1]);
        place.set_anchor_rect(at[0], at[1], 1, 1);
        place.set_anchor(xdg_positioner::Anchor::TopLeft);
        place.set_gravity(xdg_positioner::Gravity::BottomRight);
        let may = xdg_positioner::ConstraintAdjustment::all();
        place.set_constraint_adjustment(may);
        place
    }

    /// Opens a menu on a window or on another menu, and hears what comes of it.
    pub fn menu(
        &mut self,
        on: &xdg_surface::XdgSurface,
        place: &xdg_positioner::XdgPositioner,
        grabs: bool,
    ) -> Menu {
        let surface = self.surface();
        let shell = self.heard.shell.as_ref().unwrap();
        let shell = shell.get_xdg_surface(&surface, &self.handle, ());
        let popup = shell.get_popup(Some(on), place, &self.handle, ());
        if grabs {
            popup.grab(self.heard.seat.as_ref().unwrap(), self.heard.serial);
        }
        surface.commit();
        self.talk();
        for serial in self.heard.asked.drain(..) {
            shell.ack_configure(serial);
        }
        Menu {
            surface,
            shell,
            popup,
        }
    }

    pub fn is_done(&self, menu: &Menu) -> bool {
        self.heard.done.contains(&menu.popup.id())
    }

    pub fn closes(&self, menu: &Menu) {
        menu.popup.destroy();
        menu.shell.destroy();
        menu.surface.destroy();
    }

    pub fn copies(&mut self, kinds: &[&str], text: Option<&[u8]>) {
        self.heard.copies = text.map(<[u8]>::to_vec);
        let data = self.heard.data.as_ref().unwrap();
        let source = data.create_data_source(&self.handle, ());
        for kind in kinds {
            source.offer((*kind).to_owned());
        }
        let device = self.heard.device.as_ref().unwrap();
        device.set_selection(Some(&source), self.heard.serial);
        self.connection.flush().unwrap();
    }

    /// The end that what is pasted comes out of.
    pub fn pastes(&self, offer: &wl_data_offer::WlDataOffer, kind: &str) -> std::io::PipeReader {
        let (from, to) = std::io::pipe().unwrap();
        offer.receive(kind.to_owned(), to.as_fd());
        self.connection.flush().unwrap();
        from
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

    /// Has the program choose which part of the surface's picture is seen, and how large.
    pub fn view(&self, surface: &wl_surface::WlSurface) -> wp_viewport::WpViewport {
        let viewporter = self.heard.viewporter.as_ref().unwrap();
        viewporter.get_viewport(surface, &self.handle, ())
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

impl Dispatch<wl_output::WlOutput, u32> for Heard {
    fn event(
        heard: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some((size, scale)) = heard.screens.get_mut(name) else {
            return;
        };
        match event {
            wl_output::Event::Mode { width, height, .. } => *size = (width, height),
            wl_output::Event::Scale { factor } => *scale = factor,
            _ => {}
        }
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
        let (name, interface) = match event {
            wl_registry::Event::Global {
                name, interface, ..
            } => (name, interface),
            wl_registry::Event::GlobalRemove { name } => {
                if heard.screens.remove(&name).is_some() {
                    heard.counted.push(heard.screens.len());
                }
                return;
            }
            _ => return,
        };
        match interface.as_str() {
            "wl_compositor" => heard.compositor = Some(registry.bind(name, 6, handle, ())),
            "wl_subcompositor" => heard.subcompositor = Some(registry.bind(name, 1, handle, ())),
            "wl_shm" => heard.shm = Some(registry.bind(name, 1, handle, ())),
            "xdg_wm_base" => heard.shell = Some(registry.bind(name, 5, handle, ())),
            "wl_output" => {
                registry.bind::<wl_output::WlOutput, _, _>(name, 4, handle, name);
                heard.screens.insert(name, ((0, 0), 0));
                heard.counted.push(heard.screens.len());
            }
            "wp_viewporter" => heard.viewporter = Some(registry.bind(name, 1, handle, ())),
            "wl_seat" => {
                let seat: wl_seat::WlSeat = registry.bind(name, heard.version, handle, ());
                seat.get_keyboard(handle, ());
                seat.get_pointer(handle, ());
                heard.seat = Some(seat);
                heard.has_data(handle);
            }
            "wl_data_device_manager" => {
                heard.data = Some(registry.bind(name, 3, handle, ()));
                heard.has_data(handle);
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
impl Heard {
    fn has_data(&mut self, handle: &QueueHandle<Self>) {
        if let (Some(data), Some(seat)) = (&self.data, &self.seat) {
            self.device = Some(data.get_data_device(seat, handle, ()));
        }
    }
}

impl Dispatch<xdg_popup::XdgPopup, ()> for Heard {
    fn event(
        heard: &mut Self,
        popup: &xdg_popup::XdgPopup,
        event: xdg_popup::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_popup::Event::PopupDone => heard.done.push(popup.id()),
            xdg_popup::Event::Configure {
                x,
                y,
                width,
                height,
            } => heard.places.push([x, y, width, height]),
            _ => {}
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::DataOffer { .. } => heard.kinds.clear(),
            wl_data_device::Event::Selection { id } => heard.offer = id,
            _ => {}
        }
    }

    wayland_client::event_created_child!(Heard, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_data_source::WlDataSource, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { fd, .. } => match heard.copies.clone() {
                Some(text) => {
                    // As a program does that has more to do.
                    std::thread::spawn(move || {
                        let _ = std::fs::File::from(fd).write_all(&text);
                    });
                }
                None => heard.kept.push(fd),
            },
            wl_data_source::Event::Cancelled => heard.lost_clipboard += 1,
            _ => {}
        }
    }
}

/// All that comes out of it.
pub fn all_of(mut from: std::io::PipeReader) -> String {
    let mut text = String::new();
    from.read_to_string(&mut text).unwrap();
    text
}

hears!(wl_data_offer::WlDataOffer, wl_data_offer::Event::Offer { mime_type }, heard => heard.kinds.push(mime_type));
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
            wl_keyboard::Event::Keymap { fd, size, .. } => {
                let mut layout = vec![0; size as usize];
                let file = std::fs::File::from(fd);
                file.read_exact_at(&mut layout, 0).unwrap();
                let layout = String::from_utf8(layout).unwrap();
                heard.layouts.push(layout);
            }
            wl_keyboard::Event::Enter {
                keys,
                surface,
                serial,
            } => {
                heard.keys_at = Some(surface.id());
                heard.serial = serial;
                let keys = keys.as_chunks::<4>().0.iter();
                heard.held = keys.map(|key| u32::from_ne_bytes(*key)).collect();
                heard.has_focus = true;
            }
            wl_keyboard::Event::Leave { .. } => {
                heard.has_focus = false;
                heard.keys_at = None;
            }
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
        if let wl_pointer::Event::Enter { surface, .. } = &event {
            heard.mouse_at = Some(surface.id());
        }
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
            wl_pointer::Event::Leave { .. } => {
                heard.at = None;
                heard.mouse_at = None;
            }
            wl_pointer::Event::Button {
                serial,
                button,
                state,
                ..
            } => {
                let down = state == WEnum::Value(wl_pointer::ButtonState::Pressed);
                heard.serial = serial;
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
delegate_noop!(Heard: ignore wl_data_device_manager::WlDataDeviceManager);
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

delegate_noop!(Heard: wp_viewporter::WpViewporter);
delegate_noop!(Heard: wp_viewport::WpViewport);
