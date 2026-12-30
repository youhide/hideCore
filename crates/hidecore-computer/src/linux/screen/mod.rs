//! The window of a whole computer on Linux: a program of its own, there for as long as the window
//! is. It is born with one end of QEMU's display, as its input, and one of a socket to who
//! started it, as its output, on which each says one [`Word`] in a line.

mod display;
mod keys;
mod picture;

use std::collections::{BTreeSet, VecDeque};
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Write};
use std::num::NonZeroU32;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;

use serde::{Deserialize, Serialize};
use softbuffer::{Context, Surface};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, OwnedDisplayHandle};
use winit::platform::scancode::PhysicalKeyExtScancode;
use winit::platform::wayland::{ActiveEventLoopExtWayland, WindowAttributesExtWayland};
use winit::platform::x11::WindowAttributesExtX11;
use winit::window::{CustomCursor, Fullscreen, Window, WindowAttributes, WindowId};

use display::{Button, Input, News, Shared};
use picture::{Place, Rect, draw};

/// The word that makes this program the window of one that runs.
pub const WINDOW: &str = "--window";

/// By which the desktop knows whose window it is, for its icon.
const APP: &str = "io.github.youhide.hidecore";
/// The window's size, as it was the last time.
const KEPT: &str = "window.json";
const SMALLEST: LogicalSize<f64> = LogicalSize::new(640., 400.);
/// As far as a turn of a wheel by one goes, where a pointer tells it in pixels.
const NOTCH: f64 = 40.;

/// What the window and who started it say to each other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Word {
    /// The window is there.
    Shown,
    /// There can be none, and why.
    Failed(String),
    /// Bring it to the front.
    Front,
    /// The computer is in trouble that its user has to know of, or no longer is.
    Trouble(Option<Trouble>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trouble {
    pub text: String,
    /// Nothing moves in it until that is over.
    pub stands: bool,
}

impl Word {
    pub fn write(&self, mut to: impl Write) -> io::Result<()> {
        let mut line = serde_json::to_vec(self)?;
        line.push(b'\n');
        to.write_all(&line)
    }

    /// Those that come, until there is no more.
    pub fn read(from: UnixStream) -> impl Iterator<Item = Self> {
        let lines = BufReader::new(from).lines();
        lines.map_while(|line| serde_json::from_str(&line.ok()?).ok())
    }
}

/// What a window is made with, as the words after [`WINDOW`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shows {
    pub name: String,
    pub folder: PathBuf,
    /// Its size, if it never had one.
    pub size: (u32, u32),
    /// Every pixel of this computer's screen.
    pub is_sharp: bool,
}

enum Wake {
    News(News),
    Word(Word),
    /// Who started it has gone.
    Alone,
}

/// Is the window until it is closed.
pub fn show(mut words: impl Iterator<Item = OsString>) -> io::Result<()> {
    let shows = words.next().ok_or(io::ErrorKind::InvalidInput)?;
    let shows: Shows = serde_json::from_str(&shows.to_string_lossy())?;
    let end = |end: std::os::fd::BorrowedFd<'_>| end.try_clone_to_owned().map(UnixStream::from);
    let (qemu, starter) = (end(io::stdin().as_fd())?, end(io::stdout().as_fd())?);
    let its_starter = starter.try_clone()?;
    match told(move || run(shows, qemu, its_starter)) {
        Ok(()) => Ok(()),
        Err(error) => Word::Failed(plain(&error.to_string())).write(&starter),
    }
}

/// Runs it, and gives a panic as an error: that is how winit ends where a library that it opens
/// late is not there, and the user has to hear that there is no window.
fn told(run: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|panic| {
        let why = panic.downcast_ref::<String>().map(String::as_str);
        let why = why.or_else(|| panic.downcast_ref::<&str>().copied());
        Err(io::Error::other(why.unwrap_or("it ended").to_owned()))
    })
}

/// What winit complains of, without the place in its own text where it found out.
fn plain(error: &str) -> String {
    let rest = error.strip_prefix("os error at ");
    let rest = rest.and_then(|rest| rest.split_once(": "));
    rest.map_or(error, |(_, what)| what).to_owned()
}

fn run(shows: Shows, qemu: UnixStream, starter: UnixStream) -> io::Result<()> {
    let events = EventLoop::with_user_event()
        .build()
        .map_err(io::Error::other)?;
    let wake = events.create_proxy();
    let (seen, inputs) = display::connect(qemu, move |news| {
        let _ = wake.send_event(Wake::News(news));
    })?;
    let wake = events.create_proxy();
    let words = Word::read(starter.try_clone()?);
    std::thread::spawn(move || {
        for word in words {
            let _ = wake.send_event(Wake::Word(word));
        }
        let _ = wake.send_event(Wake::Alone);
    });
    let mut screen = Screen {
        display: events.owned_display_handle(),
        shows,
        starter,
        seen,
        inputs,
        window: None,
        held: BTreeSet::new(),
        wheel: [0.; 2],
        trouble: None,
        problem: None,
    };
    events.run_app(&mut screen).map_err(io::Error::other)?;
    screen.problem.map_or(Ok(()), Err)
}

struct Screen {
    display: OwnedDisplayHandle,
    shows: Shows,
    starter: UnixStream,
    seen: Shared,
    inputs: mpsc::Sender<Input>,
    window: Option<Shown>,
    /// Keys and buttons that are down inside.
    held: BTreeSet<Held>,
    /// What was turned of a wheel, and is less than a notch.
    wheel: [f64; 2],
    trouble: Option<Trouble>,
    /// Why there is no window.
    problem: Option<io::Error>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Held {
    Key(u32),
    Button(u32),
}

struct Shown {
    window: Rc<Window>,
    surface: Surface<OwnedDisplayHandle, Rc<Window>>,
    size: PhysicalSize<u32>,
    place: Place,
    /// What each of the last pictures changed in the window, the newest first: a window has a
    /// few pictures that take turns.
    drawn: VecDeque<Rect>,
    /// Whether all of it is to be drawn anew.
    is_new: bool,
    /// How many of the window's pixels one of the picture's took when the pointer was made.
    pointer: Option<(picture::Pointer, f64)>,
}

/// The size for a window: the one it had, or `new`, as far as the largest screen has room for it.
fn fits(kept: Option<(u32, u32)>, new: (u32, u32), screen: Option<(u32, u32)>) -> (u32, u32) {
    let Some((width, height)) = screen else {
        return kept.unwrap_or(new);
    };
    match kept {
        // Its user made it so. That screen may be gone.
        Some(kept) => (kept.0.min(width), kept.1.min(height)),
        // With room for its own title and for what the desktop has around it.
        None => (new.0.min(width / 10 * 9), new.1.min(height / 20 * 17)),
    }
}

/// How many pictures are kept account of.
const TURNS: usize = 4;

impl Shown {
    fn new(events: &ActiveEventLoop, screen: &Screen) -> Result<Self, Box<dyn std::error::Error>> {
        let shows = &screen.shows;
        let kept = kept(&shows.folder);
        let screens = events.available_monitors().map(|screen| {
            let size: LogicalSize<u32> = screen.size().to_logical(screen.scale_factor());
            (size.width, size.height)
        });
        // A desktop may not say how large they are.
        let screens = screens.filter(|size| size.0 > 0 && size.1 > 0);
        let largest = screens.max_by_key(|size| u64::from(size.0) * u64::from(size.1));
        let kept_size = kept.map(|kept| (kept.width, kept.height));
        let (width, height) = fits(kept_size, shows.size, largest);
        let attributes = Window::default_attributes()
            .with_title(&shows.name)
            .with_inner_size(LogicalSize::new(width, height))
            .with_min_inner_size(SMALLEST)
            .with_maximized(kept.is_some_and(|kept| kept.maximized));
        let attributes =
            <WindowAttributes as WindowAttributesExtWayland>::with_name(attributes, APP, APP);
        let attributes =
            <WindowAttributes as WindowAttributesExtX11>::with_name(attributes, APP, APP);
        let window = Rc::new(events.create_window(attributes)?);
        let context = Context::new(screen.display.clone())?;
        let surface = Surface::new(&context, window.clone())?;
        let size = window.inner_size();
        Ok(Self {
            window,
            surface,
            size,
            place: Place::of([0, 0], [size.width, size.height]),
            drawn: VecDeque::new(),
            is_new: true,
            pointer: None,
        })
    }

    /// The screen that the system inside is to have.
    fn wanted(&self, is_sharp: bool) -> [u32; 2] {
        let size = self.size;
        if is_sharp {
            return [size.width, size.height];
        }
        let size: LogicalSize<u32> = size.to_logical(self.window.scale_factor());
        [size.width, size.height]
    }

    fn draw(&mut self, seen: &Shared, stands: bool) -> Result<(), softbuffer::SoftBufferError> {
        let [width, height] = [self.size.width, self.size.height];
        let (Some(across), Some(down)) = (NonZeroU32::new(width), NonZeroU32::new(height)) else {
            return Ok(());
        };
        self.surface.resize(across, down)?;
        let mut buffer = self.surface.buffer_mut()?;
        let mut seen = seen.look();
        let all = Rect::all(width, height);
        let place = Place::of([seen.picture.width, seen.picture.height], [width, height]);
        let is_new = std::mem::take(&mut self.is_new) || place != self.place;
        self.place = place;
        let changed = seen.changed.take();
        let changed = match is_new {
            true => all,
            // Nothing is new, and yet it was asked for.
            false => changed.map_or(all, |part| place.outside(part)),
        };
        // What this one of the pictures that take turns has not seen yet.
        let age = usize::from(buffer.age());
        let anew = match age {
            1..=TURNS if self.drawn.len() >= age - 1 => {
                let missed = self.drawn.iter().take(age - 1);
                missed.fold(changed, |all, one| all.with(*one))
            }
            _ => all,
        };
        draw(
            &seen.picture,
            place,
            &mut buffer,
            width as usize,
            anew,
            stands,
        );
        drop(seen);
        self.drawn.push_front(changed);
        self.drawn.truncate(TURNS);
        let side = |side| NonZeroU32::new(side).unwrap_or(NonZeroU32::MIN);
        self.window.pre_present_notify();
        buffer.present_with_damage(&[softbuffer::Rect {
            x: anew.x,
            y: anew.y,
            width: side(anew.width),
            height: side(anew.height),
        }])
    }

    /// Has the pointer look as the system inside wants it.
    fn point(&mut self, events: &ActiveEventLoop, seen: &Shared) {
        let mut seen = seen.look();
        let size = [seen.picture.width, seen.picture.height];
        let times = Place::of(size, [self.size.width, self.size.height]).times();
        // Wayland counts a pointer's pixels as it counts a window's, and X11 as the screen's.
        let times = match events.is_wayland() {
            true => times / self.window.scale_factor(),
            false => times,
        };
        let new = seen.pointer.take();
        let has_pointer = seen.has_pointer;
        drop(seen);
        let known = self.pointer.take();
        let is_new = new.is_some() || known.as_ref().is_some_and(|(_, before)| *before != times);
        self.pointer = new
            .or(known.map(|(pointer, _)| pointer))
            .map(|it| (it, times));
        // One that the system inside draws into its picture, as hideOS does, is not doubled.
        self.window
            .set_cursor_visible(has_pointer && self.pointer.is_some());
        let Some((pointer, _)) = self.pointer.as_ref().filter(|_| is_new) else {
            return;
        };
        let (width, height, [x, y], colors) = pointer.colors(times);
        match CustomCursor::from_rgba(colors, width, height, x, y) {
            Ok(cursor) => self.window.set_cursor(events.create_custom_cursor(cursor)),
            Err(error) => eprintln!("hidecore-computer: {error}"),
        }
    }
}

impl Screen {
    fn say(&self, input: Input) {
        // Its end is heard of elsewhere.
        let _ = self.inputs.send(input);
    }

    fn hold(&mut self, held: Held, down: bool) {
        // Those that went down elsewhere do not come up here.
        let is_new = match down {
            true => self.held.insert(held),
            false => self.held.remove(&held),
        };
        if is_new {
            self.say(match held {
                Held::Key(key) => Input::Key(key, down),
                Held::Button(button) => Input::Button(BUTTONS[button as usize], down),
            });
        }
    }

    fn let_go(&mut self) {
        for held in self.held.clone() {
            self.hold(held, false);
        }
    }

    fn resized(&self) {
        if let Some(shown) = &self.window {
            let [width, height] = shown.wanted(self.shows.is_sharp);
            if width > 0 && height > 0 {
                self.say(Input::Size([width, height]));
            }
            shown.window.request_redraw();
        }
    }

    fn key(&mut self, event: &KeyEvent) {
        let Some(key) = event.physical_key.to_scancode().and_then(keys::number) else {
            return;
        };
        let down = event.state == ElementState::Pressed;
        if down && self.is_ours(key) {
            // The two that are held for it were not meant for the system inside.
            self.let_go();
            self.fill(None);
            return;
        }
        // It repeats them itself.
        if !event.repeat {
            self.hold(Held::Key(key), down);
        }
    }

    /// Control, Alt and Enter fill the screen, or leave it.
    fn is_ours(&self, key: u32) -> bool {
        let has = |keys: [u32; 2]| keys.iter().any(|key| self.held.contains(&Held::Key(*key)));
        key == 28 && has([29, 0x9d]) && has([56, 0xb8])
    }

    fn fill(&self, fills: Option<bool>) {
        if let Some(shown) = &self.window {
            let fills = fills.unwrap_or_else(|| shown.window.fullscreen().is_none());
            let how = fills.then_some(Fullscreen::Borderless(None));
            shown.window.set_fullscreen(how);
        }
    }

    fn turn(&mut self, delta: MouseScrollDelta) {
        let by = match delta {
            MouseScrollDelta::LineDelta(x, y) => [f64::from(x), f64::from(y)],
            MouseScrollDelta::PixelDelta(PhysicalPosition { x, y }) => {
                let times = self.window.as_ref();
                let times = times.map_or(1., |shown| shown.window.scale_factor()) * NOTCH;
                [x / times, y / times]
            }
        };
        let ways = [
            [Button::ToTheLeft, Button::ToTheRight],
            [Button::Up, Button::Down],
        ];
        for (side, [first, second]) in ways.into_iter().enumerate() {
            let all = self.wheel[side] + by[side];
            self.wheel[side] = all.fract();
            let button = if all > 0. { first } else { second };
            // A wheel that is turned as fast as it goes. More is an error.
            for _ in 0..(all.abs() as u32).min(100) {
                self.say(Input::Button(button, true));
                self.say(Input::Button(button, false));
            }
        }
    }

    fn trouble(&mut self, trouble: Option<Trouble>) {
        self.trouble = trouble;
        let Some(shown) = &mut self.window else {
            return;
        };
        let name = &self.shows.name;
        let title = match &self.trouble {
            Some(trouble) => format!("{name}: {}", trouble.text),
            None => name.clone(),
        };
        shown.window.set_title(&title);
        shown.is_new = true;
        shown.window.request_redraw();
        if self.trouble.is_some() {
            // Its title is where it says so.
            self.fill(Some(false));
        }
    }

    fn close(&mut self, events: &ActiveEventLoop) {
        self.let_go();
        if let Some(shown) = &self.window {
            keep(&self.shows.folder, &shown.window);
        }
        events.exit();
    }
}

const BUTTONS: [Button; 5] = [
    Button::Left,
    Button::Middle,
    Button::Right,
    Button::Back,
    Button::Forward,
];

impl ApplicationHandler<Wake> for Screen {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        match Shown::new(events, self) {
            Ok(shown) => {
                shown.window.set_cursor_visible(false);
                self.window = Some(shown);
                self.resized();
                let _ = Word::Shown.write(&self.starter);
            }
            Err(error) => {
                self.problem = Some(io::Error::other(error.to_string()));
                events.exit();
            }
        }
    }

    fn user_event(&mut self, events: &ActiveEventLoop, wake: Wake) {
        match wake {
            Wake::News(News::Seen) => {
                if let Some(shown) = &mut self.window {
                    shown.point(events, &self.seen);
                    if self.seen.look().changed.is_some() {
                        shown.window.request_redraw();
                    }
                }
            }
            Wake::Word(Word::Front) => {
                if let Some(shown) = &self.window {
                    shown.window.set_minimized(false);
                    shown.window.focus_window();
                }
            }
            Wake::Word(Word::Trouble(trouble)) => self.trouble(trouble),
            Wake::Word(_) => {}
            Wake::News(News::Gone) | Wake::Alone => self.close(events),
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(shown) = &mut self.window else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => self.close(events),
            WindowEvent::RedrawRequested => {
                let stands = self.trouble.as_ref().is_some_and(|trouble| trouble.stands);
                if let Err(error) = shown.draw(&self.seen, stands) {
                    self.problem = Some(io::Error::other(error.to_string()));
                    events.exit();
                }
            }
            WindowEvent::Resized(size) => {
                shown.size = size;
                shown.is_new = true;
                self.resized();
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                shown.size = shown.window.inner_size();
                shown.is_new = true;
                shown.point(events, &self.seen);
                self.resized();
            }
            WindowEvent::Focused(false) => self.let_go(),
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => self.key(&event),
            WindowEvent::CursorMoved { position, .. } => {
                let at = shown.place.inside(position.x, position.y);
                self.say(Input::Pointer(at));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => 0,
                    MouseButton::Middle => 1,
                    MouseButton::Right => 2,
                    MouseButton::Back => 3,
                    MouseButton::Forward => 4,
                    MouseButton::Other(_) => return,
                };
                self.hold(Held::Button(button), state == ElementState::Pressed);
            }
            WindowEvent::MouseWheel { delta, .. } => self.turn(delta),
            _ => {}
        }
    }
}

/// Of a window, in the desktop's own pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    width: u32,
    height: u32,
    maximized: bool,
}

fn kept(folder: &Path) -> Option<Kept> {
    let kept: Kept = serde_json::from_slice(&std::fs::read(folder.join(KEPT)).ok()?).ok()?;
    (kept.width > 0 && kept.height > 0).then_some(kept)
}

fn keep(folder: &Path, window: &Window) {
    let maximized = window.is_maximized();
    // One that fills the screen has no size of its own then: what was kept of it counts.
    let before = kept(folder).filter(|_| maximized || window.fullscreen().is_some());
    let size: LogicalSize<u32> = window.inner_size().to_logical(window.scale_factor());
    let now = Kept {
        width: before.map_or(size.width, |kept| kept.width),
        height: before.map_or(size.height, |kept| kept.height),
        maximized,
    };
    if let Err(error) = serde_json::to_vec(&now)
        .map_err(io::Error::other)
        .and_then(|text| std::fs::write(folder.join(KEPT), text))
    {
        eprintln!("hidecore-computer: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_complaint_has_no_place_of_a_text() {
        assert_eq!(
            plain("os error at /a/mod.rs:7: no display: none"),
            "no display: none"
        );
        assert_eq!(plain("no: nothing"), "no: nothing");
    }

    #[test]
    fn a_window_is_not_larger_than_the_screen() {
        let (new, small) = ((1440, 900), Some((1280, 800)));
        assert_eq!(fits(None, new, None), new);
        assert_eq!(fits(None, new, Some((2560, 1440))), new);
        assert_eq!(fits(None, new, small), (1152, 680));
        assert_eq!(fits(Some((1270, 790)), new, small), (1270, 790));
        assert_eq!(fits(Some((1900, 700)), new, small), (1280, 700));
    }

    #[test]
    fn a_library_that_is_not_there_is_told() {
        let name = "libxkbcommon-x11.so";
        let error = told(|| panic!("Library {name} could not be loaded.")).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Library libxkbcommon-x11.so could not be loaded."
        );
        told(|| Ok(())).unwrap();
    }

    #[test]
    fn words_come_as_they_went() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let trouble = Trouble {
            text: "one\ntwo".into(),
            stands: true,
        };
        let all = [
            Word::Shown,
            Word::Trouble(Some(trouble)),
            Word::Trouble(None),
            Word::Failed("no \"screen\"".into()),
        ];
        for word in &all {
            word.write(&ours).unwrap();
        }
        drop(ours);
        assert_eq!(Word::read(theirs).collect::<Vec<_>>(), all);
    }
}
