//! The other end of QEMU's screen: D-Bus between the two alone, on a socket that has no name.
//! It has the picture sent to it as it changes, and tells of keys and the pointer.

use std::io;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, MutexGuard, mpsc};

use serde_bytes::Bytes;
use zbus::connection::Builder;
use zbus::{Connection, Fd, block_on, interface, proxy};

use super::picture::{Picture, Pointer, Rect};

const LISTENER: &str = "/org/qemu/Display1/Listener";

/// What the user does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// A key by QEMU's number for it, and whether it goes down.
    Key(u32, bool),
    /// The pointer is at this pixel of the picture.
    Pointer([u32; 2]),
    Button(Button, bool),
    /// The screen that the system inside is to have. It takes it or not.
    Size([u32; 2]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
    Up,
    Down,
    Back,
    Forward,
    ToTheLeft,
    ToTheRight,
}

/// What there is to see.
#[derive(Debug, Default)]
pub struct Seen {
    pub picture: Picture,
    /// What of it is new since it was last drawn.
    pub changed: Option<Rect>,
    /// A new pointer, until it is taken.
    pub pointer: Option<Pointer>,
    /// Whether the system inside has a pointer to be seen.
    pub has_pointer: bool,
    /// Whether who draws was told and did not look yet.
    is_told: bool,
}

impl Seen {
    fn add(&mut self, new: Option<Rect>) {
        self.changed = match (self.changed, new) {
            (Some(before), Some(new)) => Some(before.with(new)),
            (before, new) => before.or(new),
        };
    }
}

/// Between the thread that hears from QEMU and the window's.
#[derive(Clone)]
pub struct Shared(Arc<Mutex<Seen>>);

impl Shared {
    pub fn look(&self) -> MutexGuard<'_, Seen> {
        let mut seen = self.0.lock().expect("never poisoned");
        seen.is_told = false;
        seen
    }
}

pub enum News {
    /// There is something new to see.
    Seen,
    /// QEMU has gone.
    Gone,
}

struct Listener<F> {
    seen: Arc<Mutex<Seen>>,
    tell: F,
}

impl<F: Fn(News)> Listener<F> {
    fn change(&self, change: impl FnOnce(&mut Seen) -> io::Result<()>) {
        let mut seen = self.seen.lock().expect("never poisoned");
        // It goes on without what cannot be read.
        if let Err(error) = change(&mut seen) {
            eprintln!("hidecore-computer: {error}");
            return;
        }
        if !std::mem::replace(&mut seen.is_told, true) {
            (self.tell)(News::Seen);
        }
    }
}

#[interface(name = "org.qemu.Display1.Listener", spawn = false)]
impl<F: Fn(News) + Send + Sync + 'static> Listener<F> {
    async fn scanout(&self, width: u32, height: u32, stride: u32, format: u32, data: &Bytes) {
        self.change(|seen| {
            let new = seen
                .picture
                .replace([width, height], stride, format, data)?;
            seen.add(new);
            Ok(())
        });
    }

    #[expect(clippy::too_many_arguments, reason = "QEMU's own")]
    async fn update(
        &self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        stride: u32,
        format: u32,
        data: &Bytes,
    ) {
        let side = |side| u32::try_from(side).unwrap_or(u32::MAX);
        let part = Rect {
            x: side(x),
            y: side(y),
            width: side(width),
            height: side(height),
        };
        self.change(|seen| {
            seen.picture.change(part, stride, format, data)?;
            seen.add(Some(part));
            Ok(())
        });
    }

    /// There is no picture, as between two systems. What was there stays until there is one.
    async fn disable(&self) {}

    async fn mouse_set(&self, _x: i32, _y: i32, on: i32) {
        self.change(|seen| {
            seen.has_pointer = on != 0;
            Ok(())
        });
    }

    async fn cursor_define(&self, width: i32, height: i32, hot_x: i32, hot_y: i32, data: &Bytes) {
        self.change(|seen| {
            seen.pointer = Some(Pointer::read([width, height], [hot_x, hot_y], data)?);
            seen.has_pointer = true;
            Ok(())
        });
    }

    /// The faster ways to send a picture that this one knows.
    #[zbus(property)]
    fn interfaces(&self) -> Vec<String> {
        Vec::new()
    }
}

#[proxy(
    interface = "org.qemu.Display1.Console",
    default_path = "/org/qemu/Display1/Console_0",
    default_service = "org.qemu"
)]
trait Console {
    fn register_listener(&self, listener: Fd<'_>) -> zbus::Result<()>;

    #[zbus(name = "SetUIInfo", no_reply)]
    fn set_ui_info(
        &self,
        width_mm: u16,
        height_mm: u16,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    ) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.qemu.Display1.Keyboard",
    default_path = "/org/qemu/Display1/Console_0",
    default_service = "org.qemu"
)]
trait Keyboard {
    #[zbus(no_reply)]
    fn press(&self, key: u32) -> zbus::Result<()>;
    #[zbus(no_reply)]
    fn release(&self, key: u32) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.qemu.Display1.Mouse",
    default_path = "/org/qemu/Display1/Console_0",
    default_service = "org.qemu"
)]
trait Mouse {
    #[zbus(no_reply)]
    fn press(&self, button: u32) -> zbus::Result<()>;
    #[zbus(no_reply)]
    fn release(&self, button: u32) -> zbus::Result<()>;
    #[zbus(no_reply)]
    fn set_abs_position(&self, x: u32, y: u32) -> zbus::Result<()>;
}

/// `stream` is QEMU's end of the socket's other side. `tell` hears of what is new, on threads of
/// its own.
pub fn connect(
    stream: UnixStream,
    tell: impl Fn(News) + Clone + Send + Sync + 'static,
) -> io::Result<(Shared, mpsc::Sender<Input>)> {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let shared = Shared(seen.clone());
    let gone = tell.clone();
    let (to_us, listening) = block_on(open(stream, Listener { seen, tell }))
        .map_err(|error| io::Error::other(format!("QEMU does not show its screen: {error}")))?;
    let (send, inputs) = mpsc::channel();
    let watched = to_us.clone();
    std::thread::spawn(move || {
        block_on(watched.closed());
        gone(News::Gone);
    });
    std::thread::spawn(move || {
        // A listener is there for as long as its connection.
        let _listening = listening;
        let _ = block_on(pass_on(&to_us, &inputs));
    });
    Ok((shared, send))
}

async fn open<F: Fn(News) + Send + Sync + 'static>(
    stream: UnixStream,
    listener: Listener<F>,
) -> zbus::Result<(Connection, Connection)> {
    let to_us = Builder::unix_stream(stream).p2p().build().await?;
    let console = ConsoleProxy::new(&to_us).await?;
    let (ours, theirs) = UnixStream::pair()?;
    console.register_listener(theirs.as_fd().into()).await?;
    drop(theirs);
    let listening = Builder::unix_stream(ours)
        .p2p()
        .serve_at(LISTENER, listener)
        .build()
        .await?;
    Ok((to_us, listening))
}

/// Tells QEMU of all that comes, until it has gone or the window has.
async fn pass_on(to: &Connection, inputs: &mpsc::Receiver<Input>) -> zbus::Result<()> {
    let console = ConsoleProxy::new(to).await?;
    let keyboard = KeyboardProxy::new(to).await?;
    let mouse = MouseProxy::new(to).await?;
    while let Ok(first) = inputs.recv() {
        for input in latest(first, inputs) {
            match input {
                Input::Key(key, true) => keyboard.press(key).await?,
                Input::Key(key, false) => keyboard.release(key).await?,
                Input::Pointer([x, y]) => mouse.set_abs_position(x, y).await?,
                Input::Button(button, true) => mouse.press(button as u32).await?,
                Input::Button(button, false) => mouse.release(button as u32).await?,
                Input::Size([width, height]) => {
                    // As many millimeters as on a usual screen: 96 pixels are an inch.
                    let long = |side: u32| (side * 254 / 960).min(u16::MAX.into()) as u16;
                    let (across, down) = (long(width), long(height));
                    console
                        .set_ui_info(across, down, 0, 0, width, height)
                        .await?;
                }
            }
        }
    }
    Ok(())
}

/// All that is there, without the places that the pointer only passed.
fn latest(first: Input, more: &mpsc::Receiver<Input>) -> Vec<Input> {
    let mut all = vec![first];
    for input in more.try_iter() {
        match (all.last_mut(), input) {
            (Some(Input::Pointer(at)), Input::Pointer(to)) => *at = to,
            (Some(Input::Size(size)), Input::Size(to)) => *size = to,
            _ => all.push(input),
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use zbus::Guid;

    use super::*;

    /// In the place of QEMU: what it is told, and the way to its listener.
    #[derive(Clone)]
    struct Qemu {
        told: mpsc::Sender<String>,
        listener: mpsc::Sender<UnixStream>,
    }

    impl Qemu {
        fn note(&self, what: String) {
            self.told.send(what).unwrap();
        }
    }

    struct Console(Qemu);
    struct Keyboard(Qemu);
    struct Mouse(Qemu);

    #[interface(name = "org.qemu.Display1.Console", spawn = false)]
    impl Console {
        async fn register_listener(&self, listener: Fd<'_>) {
            let listener = listener.as_fd().try_clone_to_owned().unwrap();
            self.0.listener.send(listener.into()).unwrap();
        }

        #[zbus(name = "SetUIInfo")]
        async fn set_ui_info(&self, across: u16, down: u16, _x: i32, _y: i32, w: u32, h: u32) {
            self.0.note(format!("size {w}x{h}, {across}x{down} mm"));
        }
    }

    #[interface(name = "org.qemu.Display1.Keyboard", spawn = false)]
    impl Keyboard {
        async fn press(&self, key: u32) {
            self.0.note(format!("key {key}"));
        }

        async fn release(&self, key: u32) {
            self.0.note(format!("key {key} up"));
        }
    }

    #[interface(name = "org.qemu.Display1.Mouse", spawn = false)]
    impl Mouse {
        async fn press(&self, button: u32) {
            self.0.note(format!("button {button}"));
        }

        async fn release(&self, button: u32) {
            self.0.note(format!("button {button} up"));
        }

        async fn set_abs_position(&self, x: u32, y: u32) {
            self.0.note(format!("at {x},{y}"));
        }
    }

    #[test]
    fn it_sees_what_qemu_shows_and_tells_what_the_user_does() {
        const PATH: &str = "/org/qemu/Display1/Console_0";
        const XRGB: u32 = 0x2002_0888;
        let (ours, theirs) = UnixStream::pair().unwrap();
        let (told, hears) = mpsc::channel();
        let (listener, listeners) = mpsc::channel();
        let qemu = Qemu { told, listener };
        let runs = std::thread::spawn(move || {
            let (console, keyboard) = (Console(qemu.clone()), Keyboard(qemu.clone()));
            let builder = Builder::unix_stream(theirs)
                .server(Guid::generate())
                .p2p()
                .serve_at(PATH, console)
                .serve_at(PATH, keyboard)
                .serve_at(PATH, Mouse(qemu));
            let qemu = block_on(builder.build()).unwrap();
            let listener = listeners.recv().unwrap();
            let builder = Builder::unix_stream(listener).server(Guid::generate());
            (qemu, block_on(builder.p2p().build()).unwrap())
        });
        let (tell, news) = mpsc::channel();
        let (seen, does) = connect(ours, move |news| {
            let _ = tell.send(matches!(news, News::Gone));
        })
        .unwrap();
        let (qemu, shows) = runs.join().unwrap();
        let show = |what: &str, body: &(dyn Fn() -> zbus::Result<zbus::Message> + Sync)| {
            let answer = body().unwrap_or_else(|error| panic!("{what}: {error}"));
            assert_eq!(answer.body().signature().to_string(), "", "{what}");
        };
        let interface = Some("org.qemu.Display1.Listener");
        let bytes = |many: usize| serde_bytes::ByteBuf::from(vec![7; many]);
        show("a picture", &|| {
            let all = (4_u32, 2_u32, 16_u32, XRGB, bytes(32));
            block_on(shows.call_method(None::<&str>, LISTENER, interface, "Scanout", &all))
        });
        let wait = Duration::from_secs(20);
        assert!(!news.recv_timeout(wait).unwrap());
        assert_eq!(seen.look().changed.take(), Some(Rect::all(4, 2)));
        show("a part", &|| {
            let part = (1_i32, 0_i32, 2_i32, 1_i32, 8_u32, XRGB, bytes(8));
            block_on(shows.call_method(None::<&str>, LISTENER, interface, "Update", &part))
        });
        assert!(!news.recv_timeout(wait).unwrap());
        // What cannot be is left out, and told of to nobody.
        show("no part", &|| {
            let part = (-1_i32, 0_i32, 2_i32, 1_i32, 8_u32, XRGB, bytes(8));
            block_on(shows.call_method(None::<&str>, LISTENER, interface, "Update", &part))
        });
        show("a pointer", &|| {
            let pointer = (2_i32, 1_i32, 1_i32, 0_i32, bytes(8));
            block_on(shows.call_method(None::<&str>, LISTENER, interface, "CursorDefine", &pointer))
        });
        let mut now = seen.look();
        assert_eq!(now.changed.map(|part| (part.x, part.width)), Some((1, 2)));
        assert_eq!(now.pointer.take().map(|pointer| pointer.hot), Some([1, 0]));
        assert!(now.has_pointer);
        drop(now);

        for input in [
            Input::Key(30, true),
            Input::Key(30, false),
            Input::Button(Button::Right, true),
            Input::Pointer([3, 1]),
            Input::Size([960, 480]),
        ] {
            does.send(input).unwrap();
        }
        let hears: Vec<_> = (0..5).map(|_| hears.recv_timeout(wait).unwrap()).collect();
        let size = "size 960x480, 254x127 mm";
        assert_eq!(hears, ["key 30", "key 30 up", "button 2", "at 3,1", size]);

        block_on(qemu.close()).unwrap();
        while !news.recv_timeout(wait).unwrap() {}
    }

    #[test]
    fn only_the_places_passed_are_left_out() {
        let (send, inputs) = mpsc::channel();
        let click = Input::Button(Button::Left, true);
        for input in [
            Input::Pointer([1, 1]),
            Input::Pointer([2, 2]),
            click,
            Input::Pointer([3, 3]),
            Input::Pointer([4, 4]),
        ] {
            send.send(input).unwrap();
        }
        let first = inputs.recv().unwrap();
        let (second, last) = (Input::Pointer([2, 2]), Input::Pointer([4, 4]));
        assert_eq!(latest(first, &inputs), [second, click, last]);
    }
}
