//! What is between the stream to the compositor and the Mac's windows.
#![cfg(target_os = "macos")]

mod frames;

use std::collections::HashMap;
use std::convert::Infallible;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver};

use hidecore_desktop::picture::{PIXEL, unpack};
use hidecore_desktop::wire::{Decoder, encode};
use hidecore_desktop::{
    CLIPBOARD, Cursor, FAR, FromGuest, FromScreen, Place, Pointer, TEXT, VERSION, WINDOWS, Window,
};
use hidecore_platform::log;
use hidecore_platform::macos::desktop::{self, Desk, Order, Picture, Text};

use frames::Frames;

/// Shows what comes over the stream until it ends, and then ends the process. It must be called on the
/// main thread, and returns only if it cannot begin.
pub fn show(stream: UnixStream) -> io::Result<Infallible> {
    let (says, said) = mpsc::channel();
    let mut to = stream.try_clone()?;
    std::thread::spawn(move || {
        if let Err(error) = write(&said, &mut to) {
            end(&error);
        }
    });
    std::thread::spawn(move || {
        let error = match read(stream, |order| Desk.tell(order)) {
            Ok(()) => std::process::exit(0),
            Err(error) => error,
        };
        end(&error);
    });
    desktop::run(move |message, bytes| {
        // Whoever writes them ends the process if that is over.
        let _ = says.send((message, bytes.to_vec()));
    })
    .map_err(io::Error::other)?;
    Err(io::Error::other("the windows ended"))
}

fn end(error: &io::Error) {
    log::line(format_args!("{error}"));
    std::process::exit(1);
}

/// Everything that waits goes at once. Of the ways that the mouse or a window took meanwhile only the
/// last place counts.
fn write(said: &Receiver<(FromScreen, Vec<u8>)>, to: &mut impl Write) -> io::Result<()> {
    let mut bytes = Vec::new();
    while let Ok(first) = said.recv() {
        let mut last = first;
        while let Ok(next) = said.try_recv() {
            if !is_overtaken(&last.0, &next.0) {
                encode(&last.0, &last.1, &mut bytes);
            }
            last = next;
        }
        encode(&last.0, &last.1, &mut bytes);
        to.write_all(&bytes)?;
        bytes.clear();
    }
    Ok(())
}

fn is_overtaken(one: &FromScreen, by: &FromScreen) -> bool {
    let place = |message: &FromScreen| match message {
        FromScreen::Pointer {
            window,
            pointer: Pointer::At { .. },
            ..
        } => Some((*window, 0)),
        FromScreen::Room { window, .. } => Some((*window, 1)),
        _ => None,
    };
    place(one).is_some() && place(one) == place(by)
}

/// What the compositor says, until it ends the stream.
fn read(mut from: impl Read, tell: impl Fn(Order)) -> io::Result<()> {
    let mut decoder = Decoder::default();
    let mut screen = Windows::default();
    let mut room = vec![0; 256 << 10];
    loop {
        match from.read(&mut room)? {
            0 => return Ok(()),
            read => decoder.push(&room[..read]),
        }
        while let Some((message, bytes)) = decoder.take()? {
            if let Some(order) = screen.hears(message, bytes)? {
                tell(order);
            }
        }
    }
}

/// What came of each window. It believes nothing: an error ends the stream.
#[derive(Default)]
struct Windows {
    greeted: bool,
    all: HashMap<u32, Shown>,
    /// What came so far of a text that a program copied, and its number.
    copied: (u64, Vec<u8>),
}

#[derive(Default)]
struct Shown {
    frames: Frames,
    is_menu: bool,
    /// What the picture that has begun is besides its pixels.
    begun: Option<Begun>,
}

struct Begun {
    number: u64,
    scale: u32,
    opaque: bool,
    answers: u64,
    place: Option<Place>,
}

impl Windows {
    fn hears(&mut self, message: FromGuest, bytes: &[u8]) -> io::Result<Option<Order>> {
        let has_bytes = matches!(
            message,
            FromGuest::Parts { .. }
                | FromGuest::Copied { .. }
                | FromGuest::Cursor {
                    cursor: Cursor::Picture { .. },
                    ..
                }
        );
        if !has_bytes && !bytes.is_empty() {
            return Err(wrong("there are bytes of nothing"));
        }
        if let FromGuest::Hello { version } = message {
            if version != VERSION || self.greeted {
                return Err(wrong(&format!("the compositor speaks version {version}")));
            }
            self.greeted = true;
            return Ok(None);
        }
        if !self.greeted {
            return Err(wrong("the compositor did not say its version"));
        }
        let order = match message {
            FromGuest::Hello { .. } => None,
            FromGuest::Window(about) => Some(self.is(about)?),
            FromGuest::Gone { window } => {
                let was = self.all.remove(&window);
                was.map(|_| Order::Gone(window))
            }
            FromGuest::Picture {
                window,
                number,
                width,
                height,
                scale,
                opaque,
                answers,
                place,
            } => {
                if let Some(shown) = self.all.get_mut(&window) {
                    check_scale(scale)?;
                    check_place(place, shown.is_menu)?;
                    shown.frames.begin(width, height)?;
                    shown.begun = Some(Begun {
                        number,
                        scale,
                        opaque,
                        answers,
                        place,
                    });
                }
                None
            }
            FromGuest::Parts { window, parts } => {
                if let Some(shown) = self.all.get_mut(&window) {
                    shown.frames.put(&parts, bytes)?;
                }
                None
            }
            FromGuest::Complete { window, number } => match self.all.get_mut(&window) {
                Some(shown) => Some(Order::Show(shown.complete(window, number)?)),
                None => None,
            },
            FromGuest::Cursor { window, cursor } => {
                let cursor = drawn(cursor, bytes)?;
                let is_there = self.all.contains_key(&window);
                is_there.then_some(Order::Cursor(window, cursor))
            }
            FromGuest::Wish { window, wish } => {
                let is_there = self.all.contains_key(&window);
                is_there.then_some(Order::Wish(window, wish))
            }
            FromGuest::Copied { number, last } => self.copies(number, last, bytes)?,
            FromGuest::NotCopied => Some(Order::NotCopied),
            FromGuest::Paste { number } => Some(Order::Paste(number)),
        };
        Ok(order)
    }

    fn is(&mut self, about: Window) -> io::Result<Order> {
        let machine = about.machine.as_deref().unwrap_or_default();
        if [&about.title, &about.program, machine]
            .iter()
            .any(|text| text.len() > TEXT)
        {
            return Err(wrong("a window has too long a name"));
        }
        if !self.all.contains_key(&about.window) && self.all.len() == WINDOWS {
            return Err(wrong("there are too many windows"));
        }
        let has_parent = |parent| parent != about.window && self.all.contains_key(&parent);
        if about.is_menu && !about.parent.is_some_and(has_parent) {
            return Err(wrong("a menu is on no window"));
        }
        let is_new = !self.all.contains_key(&about.window);
        let shown = self.all.entry(about.window).or_default();
        if !is_new && shown.is_menu != about.is_menu {
            return Err(wrong("a window is a menu, or none, all of a sudden"));
        }
        shown.is_menu = about.is_menu;
        Ok(Order::Window(about))
    }

    fn copies(&mut self, number: u64, last: bool, bytes: &[u8]) -> io::Result<Option<Order>> {
        let (of, text) = &mut self.copied;
        if *of != number {
            // The one before was given up.
            *of = number;
            text.clear();
        }
        if text.len() + bytes.len() > CLIPBOARD {
            return Err(wrong("a text that was copied is too long"));
        }
        text.extend(bytes);
        if !last {
            return Ok(None);
        }
        let text = String::from_utf8(std::mem::take(text));
        // What is wrong with it would be some of the text.
        let text = text.map_err(|_| wrong("a text that was copied is none"))?;
        Ok(Some(Order::Copied(Text(text))))
    }
}

impl Shown {
    fn complete(&mut self, window: u32, number: u64) -> io::Result<Picture> {
        let begun = self.begun.take().filter(|begun| begun.number == number);
        let begun = begun.ok_or_else(|| wrong("a picture ends that did not begin"))?;
        let (pixels, (width, height)) = self.frames.complete()?;
        Ok(Picture {
            window,
            number,
            pixels,
            width,
            height,
            scale: begun.scale,
            opaque: begun.opaque,
            answers: begun.answers,
            place: begun.place,
        })
    }
}

fn drawn(cursor: Cursor, bytes: &[u8]) -> io::Result<desktop::Cursor> {
    Ok(match cursor {
        Cursor::Named { name } => desktop::Cursor::Named(name),
        Cursor::Hidden => desktop::Cursor::Hidden,
        Cursor::Picture {
            width,
            height,
            scale,
            x,
            y,
            packed,
        } => {
            check_scale(scale)?;
            if width == 0 || height == 0 || width > 1024 || height > 1024 {
                return Err(wrong("a pointer is empty or too large"));
            }
            let (size, mut room) = (width as usize * height as usize * PIXEL, Vec::new());
            desktop::Cursor::Picture {
                pixels: unpack(bytes, packed, size, &mut room)?.to_vec(),
                width,
                height,
                scale,
                at: (x.min(width), y.min(height)),
            }
        }
    })
}

fn check_scale(scale: u32) -> io::Result<()> {
    if (1..=8).contains(&scale) {
        Ok(())
    } else {
        Err(wrong("a picture has no such scale"))
    }
}

fn check_place(place: Option<Place>, is_menu: bool) -> io::Result<()> {
    let is_near = |at: i32| (-FAR..=FAR).contains(&at);
    match place {
        Some(Place { x, y }) if is_menu && is_near(x) && is_near(y) => Ok(()),
        None if !is_menu => Ok(()),
        _ => Err(wrong("a picture is nowhere")),
    }
}

fn wrong(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

#[cfg(test)]
mod tests {
    use hidecore_desktop::Part;
    use hidecore_desktop::picture::pack;

    use super::*;

    fn window(window: u32) -> FromGuest {
        FromGuest::Window(Window {
            window,
            machine: None,
            program: "org.example.Editor".to_owned(),
            title: "Notes".to_owned(),
            parent: None,
            is_menu: false,
            has_own_bar: false,
            least: None,
            most: None,
        })
    }

    fn picture(window: u32, number: u64, scale: u32) -> FromGuest {
        FromGuest::Picture {
            window,
            number,
            width: 4,
            height: 4,
            scale,
            opaque: true,
            answers: 3,
            place: None,
        }
    }

    fn greeted() -> Windows {
        let mut windows = Windows::default();
        let hello = FromGuest::Hello { version: VERSION };
        assert!(windows.hears(hello, &[]).unwrap().is_none());
        windows
    }

    #[test]
    fn a_window_is_shown_once_its_picture_is_whole() {
        let mut windows = greeted();
        let order = windows.hears(window(7), &[]).unwrap();
        assert!(matches!(order, Some(Order::Window(_))));
        assert!(windows.hears(picture(7, 1, 2), &[]).unwrap().is_none());
        let mut bytes = Vec::new();
        let parts = vec![pack(&[5; 64], 16, [0, 0, 4, 4], &mut bytes)];
        let parts = FromGuest::Parts { window: 7, parts };
        assert!(windows.hears(parts, &bytes).unwrap().is_none());
        let complete = FromGuest::Complete {
            window: 7,
            number: 1,
        };
        let Some(Order::Show(shown)) = windows.hears(complete, &[]).unwrap() else {
            panic!("it is shown");
        };
        assert_eq!((shown.number, shown.answers, shown.scale), (1, 3, 2));
        let gone = windows.hears(FromGuest::Gone { window: 7 }, &[]);
        assert!(matches!(gone.unwrap(), Some(Order::Gone(7))));
    }

    #[test]
    fn what_names_no_window_is_passed_over() {
        let mut windows = greeted();
        let gone = FromGuest::Gone { window: 1 };
        let complete = FromGuest::Complete {
            window: 1,
            number: 1,
        };
        for message in [picture(1, 1, 1), complete, gone] {
            assert!(windows.hears(message, &[]).unwrap().is_none());
        }
    }

    #[test]
    fn nonsense_ends_the_stream() {
        let hello = |version| FromGuest::Hello { version };
        assert!(Windows::default().hears(window(1), &[]).is_err());
        assert!(Windows::default().hears(hello(VERSION + 1), &[]).is_err());
        assert!(greeted().hears(hello(VERSION), &[]).is_err());

        let mut windows = greeted();
        windows.hears(window(1), &[]).unwrap();
        let part = Part {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            bytes: 4,
            packed: false,
        };
        let parts = FromGuest::Parts {
            window: 1,
            parts: vec![part],
        };
        // Of a picture that did not begin.
        assert!(windows.hears(parts, &[0; 4]).is_err());
        assert!(windows.hears(picture(1, 1, 0), &[]).is_err());
        assert!(windows.hears(picture(1, 1, 1), &[0]).is_err());
        windows.hears(picture(1, 1, 1), &[]).unwrap();
        let complete = FromGuest::Complete {
            window: 1,
            number: 2,
        };
        assert!(windows.hears(complete, &[]).is_err());
        let cursor = FromGuest::Cursor {
            window: 1,
            cursor: Cursor::Picture {
                width: u32::MAX,
                height: u32::MAX,
                scale: 1,
                x: 0,
                y: 0,
                packed: true,
            },
        };
        assert!(windows.hears(cursor, &[0; 4]).is_err());
        for number in 2..=WINDOWS as u32 {
            windows.hears(window(number), &[]).unwrap();
        }
        assert!(windows.hears(window(9999), &[]).is_err());
    }

    #[test]
    fn a_menu_is_on_a_window_and_says_where() {
        let menu = |number, parent| {
            let FromGuest::Window(about) = window(number) else {
                unreachable!()
            };
            FromGuest::Window(Window {
                parent,
                is_menu: true,
                ..about
            })
        };
        let at = |place| {
            let mut said = picture(2, 1, 1);
            if let FromGuest::Picture { place: at, .. } = &mut said {
                *at = place;
            }
            said
        };
        let with_menu = || {
            let mut windows = greeted();
            windows.hears(window(1), &[]).unwrap();
            windows.hears(menu(2, Some(1)), &[]).unwrap();
            windows
        };
        let place = |x, y| Some(Place { x, y });
        assert!(with_menu().hears(at(place(-5, FAR)), &[]).is_ok());
        assert!(with_menu().hears(at(None), &[]).is_err());
        assert!(with_menu().hears(at(place(0, FAR + 1)), &[]).is_err());
        assert!(with_menu().hears(at(place(i32::MIN, 0)), &[]).is_err());
        for parent in [None, Some(3), Some(9)] {
            assert!(with_menu().hears(menu(3, parent), &[]).is_err());
        }
        assert!(with_menu().hears(menu(1, Some(2)), &[]).is_err());
        assert!(with_menu().hears(window(2), &[]).is_err());
    }

    #[test]
    fn what_is_copied_is_whole_or_not_there() {
        let mut windows = greeted();
        let mut copies = |number, last, bytes: &[u8]| {
            let copied = FromGuest::Copied { number, last };
            windows.hears(copied, bytes)
        };
        assert!(copies(1, false, b"never ends").unwrap().is_none());
        assert!(copies(2, false, "Ol\u{e1}".as_bytes()).unwrap().is_none());
        let order = copies(2, true, b"!").unwrap().unwrap();
        // Not even by mistake it comes into a log.
        assert_eq!(format!("{order:?}"), "Copied(Text(5 bytes))");
        assert!(matches!(order, Order::Copied(Text(text)) if text == "Ol\u{e1}!"));
        assert!(copies(3, true, b"\xff").is_err());
        let piece = vec![b'a'; CLIPBOARD];
        assert!(copies(4, false, &piece).unwrap().is_none());
        assert!(copies(4, false, b"a").is_err());
    }

    #[test]
    fn of_the_mouse_only_the_last_place_waits() {
        let at = |window, x| FromScreen::Pointer {
            window,
            pointer: Pointer::At { x, y: 0. },
            time: 0,
        };
        let key = FromScreen::Key {
            code: 30,
            down: true,
            time: 0,
        };
        let (says, said) = mpsc::channel();
        for message in [at(1, 1.), at(1, 2.), key.clone(), at(1, 3.), at(2, 4.)] {
            says.send((message, Vec::new())).unwrap();
        }
        let pasted = FromScreen::Pasted {
            number: 1,
            last: true,
        };
        says.send((pasted.clone(), b"text".to_vec())).unwrap();
        drop(says);
        let mut bytes = Vec::new();
        write(&said, &mut bytes).unwrap();
        let mut decoder = Decoder::default();
        decoder.push(&bytes);
        let mut came = Vec::new();
        while let Some((message, bytes)) = decoder.take::<FromScreen>().unwrap() {
            assert_eq!(bytes.len(), if message == pasted { 4 } else { 0 });
            came.push(message);
        }
        assert_eq!(came, [at(1, 2.), key, at(1, 3.), at(2, 4.), pasted]);
    }
}
