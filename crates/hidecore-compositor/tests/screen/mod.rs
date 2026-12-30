//! A screen without a screen: starts the compositor as the agent does, speaks with it as the Mac's
//! program does, and puts the pictures together.

#![allow(dead_code, reason = "each test uses its own part")]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use hidecore_desktop::handover::{self, Handover};
use hidecore_desktop::picture::Canvas;
use hidecore_desktop::wire::{self, Decoder};
use hidecore_desktop::{
    Cursor, FromGuest, FromScreen, Held, Key, Keyboard, Place, Pointer, Room, Screen, Sign, Size,
    VERSION, Window, Wish,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};

pub const LIMIT: Duration = Duration::from_secs(20);

/// What a window looks like on this side.
#[derive(Default)]
pub struct Shown {
    pub facts: Option<Window>,
    pub canvas: Canvas,
    pub number: u64,
    pub scale: u32,
    pub opaque: bool,
    pub answers: u64,
    pub place: Option<Place>,
    /// The number of the last picture that is complete.
    pub complete: u64,
    pub cursor: Option<Cursor>,
    pub wishes: Vec<Wish>,
    pub gone: bool,
    /// Bytes on the stream for this window, since somebody set it to nothing.
    pub bytes: usize,
    asked: u64,
}

pub struct Desk {
    pub folder: tempfile::TempDir,
    pub compositor: Child,
    agent: OwnedFd,
    stream: UnixStream,
    came: Decoder,
    pub windows: HashMap<u32, Shown>,
    pub scale: u32,
    /// Says at once that it has seen each picture.
    pub sees: bool,
    begun: Instant,
    /// What programs copied.
    pub copied: Vec<String>,
    copying: Vec<u8>,
    pub not_copied: u32,
    /// What was asked for to be pasted while a window had the focus.
    pub pastes: Vec<u64>,
    /// How often something was, while none had it. Nothing is the answer to that.
    pub not_pasted: u32,
    /// The window that has the focus, as the Mac sees it.
    focused: Option<u32>,
}

/// The kernel's own numbers of a few keys.
const LETTERS: &str = "\0\x1b1234567890-=\0\tqwertyuiop[]\n\0asdfghjkl;'`\0\\zxcvbnm,./";

pub fn code(letter: char) -> u32 {
    let place = LETTERS.chars().position(|one| one == letter);
    let place = place.unwrap_or_else(|| {
        if letter == ' ' {
            57
        } else {
            panic!("{letter:?}")
        }
    });
    u32::try_from(place).unwrap()
}

/// That of the United States, as a Mac says it.
pub fn keyboard() -> Keyboard {
    let mut keys = Vec::new();
    for (code, letter) in (0..).zip(LETTERS.chars()) {
        if letter.is_control() {
            continue;
        }
        let shifted = match "1234567890-=[];'`\\,./".find(letter) {
            Some(place) => char::from(b"!@#$%^&*()_+{}:\"~|<>?"[place]),
            None => letter.to_ascii_uppercase(),
        };
        // Option writes other signs, and one that waits for a letter.
        let more = match letter {
            'e' => [Some(Sign::Dead('´')), Some(Sign::Writes('´'))],
            's' => [Some(Sign::Writes('ß')), Some(Sign::Writes('Í'))],
            _ => [None, None],
        };
        keys.push(Key {
            code,
            signs: [
                Some(Sign::Writes(letter)),
                Some(Sign::Writes(shifted)),
                more[0],
                more[1],
            ],
            caps: letter.is_alphabetic(),
        });
    }
    Keyboard {
        keys,
        delay: 400,
        rate: 30,
    }
}

pub fn screen(width: u32, height: u32, scale: u32) -> Screen {
    Screen {
        size: Size { width, height },
        scale,
        rate: 60,
    }
}

impl Desk {
    /// With one screen of so many pixels for each point.
    pub fn new(scale: u32, linger: Duration) -> Self {
        Self::with(scale, |compositor, folder| {
            compositor.env("XKB_CONFIG_ROOT", folder.join("xkb"));
            compositor.env("HIDECORE_LINGER", linger.as_millis().to_string());
        })
    }

    /// With a compositor that is started as `prepare` says.
    pub fn with(scale: u32, prepare: impl FnOnce(&mut Command, &Path)) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let (agent, input) = socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        // Tests are told where it is. Examples lie in a folder beside it.
        let own = std::env::current_exe().unwrap();
        let beside = own.ancestors().nth(2).unwrap().join("hidecore-compositor");
        let program =
            option_env!("CARGO_BIN_EXE_hidecore-compositor").map_or(beside, PathBuf::from);
        let mut compositor = Command::new(program);
        compositor.stdin(Stdio::from(input));
        prepare(&mut compositor, folder.path());
        let compositor = compositor.spawn().unwrap();
        let listener = UnixListener::bind(folder.path().join("wayland-0")).unwrap();
        let what = Handover::Programs {
            machine: Some("work".to_owned()),
        };
        handover::send(&agent, &what, Some(&listener.into())).unwrap();
        let stream = Self::hand_over_screen(&agent);
        let mut desk = Self {
            folder,
            compositor,
            agent,
            stream,
            came: Decoder::default(),
            windows: HashMap::new(),
            scale,
            sees: true,
            begun: Instant::now(),
            copied: Vec::new(),
            copying: Vec::new(),
            not_copied: 0,
            pastes: Vec::new(),
            not_pasted: 0,
            focused: None,
        };
        desk.hello();
        desk
    }

    fn hand_over_screen(agent: &OwnedFd) -> UnixStream {
        let (ours, theirs) = UnixStream::pair().unwrap();
        handover::send(agent, &Handover::Screen, Some(&theirs.into())).unwrap();
        ours
    }

    fn hello(&mut self) {
        self.say(&FromScreen::Hello {
            version: VERSION,
            screens: vec![screen(1440, 875, self.scale)],
            keyboard: keyboard(),
        });
    }

    /// The Mac's program ended, and another one is there.
    pub fn other_screen(&mut self) {
        self.stream = Self::hand_over_screen(&self.agent);
        self.came = Decoder::default();
        self.windows.clear();
        self.focused = None;
        self.hello();
    }

    pub fn display(&self) -> PathBuf {
        self.folder.path().join("wayland-0")
    }

    pub fn say(&mut self, message: &FromScreen) {
        let mut out = Vec::new();
        wire::encode(message, &[], &mut out);
        self.stream.write_all(&out).unwrap();
    }

    pub fn now(&self) -> u32 {
        u32::try_from(self.begun.elapsed().as_millis()).unwrap()
    }

    /// Takes what comes within `limit`, and returns after one read of it.
    pub fn listen(&mut self, limit: Duration) {
        let mut fds = [PollFd::new(&self.stream, PollFlags::IN)];
        let limit = Timespec::try_from(limit).unwrap();
        if poll(&mut fds, Some(&limit)).unwrap() == 0 {
            return;
        }
        let mut room = vec![0; 1 << 20];
        let read = self.stream.read(&mut room).unwrap();
        assert_ne!(read, 0, "the compositor ended");
        self.came.push(&room[..read]);
        let mut seen = Vec::new();
        while let Some((message, bytes)) = self.came.take::<FromGuest>().unwrap() {
            let long = bytes.len() + serde_json::to_vec(&message).unwrap().len() + 8;
            let number = match &message {
                FromGuest::Hello { version } => {
                    assert_eq!(*version, VERSION);
                    continue;
                }
                FromGuest::Copied { last, .. } => {
                    self.copying.extend(bytes);
                    if *last {
                        let text = std::mem::take(&mut self.copying);
                        self.copied.push(String::from_utf8(text).unwrap());
                    }
                    continue;
                }
                FromGuest::NotCopied => {
                    self.not_copied += 1;
                    continue;
                }
                FromGuest::Paste { number } => {
                    let number = *number;
                    if self.focused.is_some() {
                        self.pastes.push(number);
                    } else {
                        self.not_pasted += 1;
                        self.paste(number, b"");
                    }
                    continue;
                }
                FromGuest::Window(facts) => facts.window,
                FromGuest::Gone { window }
                | FromGuest::Picture { window, .. }
                | FromGuest::Parts { window, .. }
                | FromGuest::Complete { window, .. }
                | FromGuest::Cursor { window, .. }
                | FromGuest::Wish { window, .. } => *window,
            };
            let shown = self.windows.entry(number).or_default();
            shown.bytes += long;
            assert!(!shown.gone, "nothing comes of a window after it is gone");
            match message {
                FromGuest::Window(facts) => shown.facts = Some(facts),
                _ if shown.facts.is_none() => panic!("a window that was not named first"),
                FromGuest::Gone { window } => {
                    shown.gone = true;
                    if self.focused == Some(window) {
                        self.focus(None, &[]);
                    }
                }
                FromGuest::Picture {
                    number,
                    width,
                    height,
                    scale,
                    opaque,
                    answers,
                    place,
                    ..
                } => {
                    let is_menu = shown.facts.as_ref().unwrap().is_menu;
                    assert_eq!(place.is_some(), is_menu);
                    shown.place = place;
                    assert_eq!(number, shown.number + 1);
                    shown.canvas.begin(width, height).unwrap();
                    (shown.number, shown.scale) = (number, scale);
                    (shown.opaque, shown.answers) = (opaque, answers);
                }
                FromGuest::Parts { parts, .. } => shown.canvas.put(&parts, bytes).unwrap(),
                FromGuest::Complete { window, number } => {
                    assert_eq!(number, shown.number);
                    shown.complete = number;
                    seen.push(FromScreen::Taken { window, number });
                }
                FromGuest::Cursor { cursor, .. } => shown.cursor = Some(cursor),
                FromGuest::Wish { wish, .. } => shown.wishes.push(wish),
                _ => unreachable!(),
            }
        }
        if self.sees {
            for taken in seen {
                self.say(&taken);
            }
        }
    }

    /// Listens until it is so, and says how long that took.
    pub fn until(&mut self, what: &str, is_so: impl Fn(&Self) -> bool) -> Duration {
        let since = Instant::now();
        while !is_so(self) {
            assert!(since.elapsed() < LIMIT, "never: {what}");
            self.listen(Duration::from_millis(100));
        }
        since.elapsed()
    }

    /// Listens until nothing has come for so long, or three times that: a cursor may blink.
    pub fn until_quiet(&mut self, quiet: Duration) {
        let since = Instant::now();
        let mut last = since;
        let sum = |desk: &Self| {
            desk.windows
                .values()
                .map(|shown| shown.bytes)
                .sum::<usize>()
        };
        let mut had = sum(self);
        while last.elapsed() < quiet && since.elapsed() < quiet * 3 {
            self.listen(quiet.saturating_sub(last.elapsed()));
            if sum(self) != had {
                had = sum(self);
                last = Instant::now();
            }
        }
    }

    /// The window that is there, or the last one.
    pub fn any(&self) -> u32 {
        let there = self
            .windows
            .iter()
            .filter(|(_, shown)| !shown.gone && shown.complete > 0);
        *there.map(|(number, _)| number).max().expect("a window")
    }

    /// The program's answer is on the screen.
    pub fn has_answer(&self, window: u32, number: u64) -> bool {
        let shown = &self.windows[&window];
        shown.answers >= number && shown.complete == shown.number
    }

    pub fn wait_for_window(&mut self) -> u32 {
        self.until("a window with a picture", |desk| {
            desk.windows
                .values()
                .any(|shown| !shown.gone && shown.complete > 0)
        });
        self.any()
    }

    /// Asks for a size, in points, and returns the number of the question.
    pub fn configure(&mut self, window: u32, size: Option<(u32, u32)>, scale: u32) -> u64 {
        let shown = self.windows.get_mut(&window).unwrap();
        shown.asked += 1;
        let number = shown.asked;
        self.say(&FromScreen::Configure {
            window,
            number,
            size: size.map(|(width, height)| Size { width, height }),
            scale,
            active: true,
            maximized: false,
            fullscreen: false,
            resizing: false,
        });
        number
    }

    pub fn focus(&mut self, window: Option<u32>, keys: &[u32]) {
        self.focused = window;
        let keys = keys.to_vec();
        self.say(&FromScreen::Focus {
            window,
            held: Held {
                keys,
                ..Held::default()
            },
        });
    }

    pub fn key(&mut self, code: u32, down: bool) {
        let time = self.now();
        self.say(&FromScreen::Key { code, down, time });
    }

    pub fn press(&mut self, code: u32) {
        self.key(code, true);
        self.key(code, false);
    }

    pub fn point(&mut self, window: u32, pointer: Pointer) {
        let time = self.now();
        self.say(&FromScreen::Pointer {
            window,
            pointer,
            time,
        });
    }

    /// What menus may cover, from this window's top left.
    pub fn room(&mut self, window: u32, [x, y]: [i32; 2], [width, height]: [u32; 2]) {
        let room = Room {
            x,
            y,
            width,
            height,
        };
        self.say(&FromScreen::Room { window, room });
    }

    /// The windows that are there with a picture, menus last.
    pub fn shown(&self) -> Vec<u32> {
        let there = self.windows.iter();
        let there = there.filter(|(_, shown)| !shown.gone && shown.complete > 0);
        let mut there: Vec<_> = there.map(|(number, _)| *number).collect();
        there.sort_unstable();
        there
    }

    pub fn place(&self, window: u32) -> (i32, i32) {
        let place = self.windows[&window].place.expect("it is a menu");
        (place.x, place.y)
    }

    /// Gives a program what it pastes, in pieces.
    pub fn paste(&mut self, number: u64, text: &[u8]) {
        let mut pieces: Vec<_> = text.chunks(wire::BYTES).collect();
        if pieces.is_empty() {
            pieces.push(&[]);
        }
        for (place, piece) in (1..).zip(&pieces) {
            let last = place == pieces.len();
            let mut out = Vec::new();
            wire::encode(&FromScreen::Pasted { number, last }, piece, &mut out);
            self.stream.write_all(&out).unwrap();
        }
    }

    /// Processor time that the compositor has had, to a hundredth of a second. Not every kernel
    /// has the finer `schedstat`.
    pub fn worked(&self) -> Duration {
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", self.compositor.id()));
        let stat = stat.unwrap();
        // The program's name comes before, in brackets, and may have spaces.
        let (_, rest) = stat.rsplit_once(')').unwrap();
        let ticks = rest.split_whitespace().skip(11).take(2);
        Duration::from_millis(ticks.map(|ticks| ticks.parse::<u64>().unwrap() * 10).sum())
    }

    /// Kilobytes of memory that it has.
    pub fn memory(&self) -> u64 {
        let status = std::fs::read_to_string(format!("/proc/{}/status", self.compositor.id()));
        let status = status.unwrap();
        let line = status.lines().find_map(|line| line.strip_prefix("VmRSS:"));
        let line = line.unwrap().trim().trim_end_matches(" kB");
        line.parse().unwrap()
    }

    pub fn agent(&self) -> impl AsFd {
        &self.agent
    }

    /// The picture, for somebody to look at.
    pub fn save(&self, window: u32, file: &std::path::Path) {
        let canvas = &self.windows[&window].canvas;
        let (width, height) = canvas.size();
        let mut out = format!("P6 {width} {height} 255\n").into_bytes();
        for pixel in canvas.pixels().as_chunks::<4>().0 {
            out.extend([pixel[2], pixel[1], pixel[0]]);
        }
        std::fs::write(file, out).unwrap();
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = self.compositor.kill();
        let _ = self.compositor.wait();
    }
}
