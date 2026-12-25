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
use hidecore_desktop::{Cursor, FromGuest, FromScreen, Pointer, TEXT, VERSION, WINDOWS, Window};
use hidecore_platform::macos::desktop::{self, Desk, Order, Picture};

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
    desktop::run(move |message| {
        // Whoever writes them ends the process if that is over.
        let _ = says.send(message);
    })
    .map_err(io::Error::other)?;
    Err(io::Error::other("the windows ended"))
}

fn end(error: &io::Error) {
    eprintln!("hidecore-screen: {error}");
    std::process::exit(1);
}

/// Everything that waits goes at once. Of the ways that the mouse took meanwhile only the last place
/// counts.
fn write(said: &Receiver<FromScreen>, to: &mut impl Write) -> io::Result<()> {
    let mut bytes = Vec::new();
    while let Ok(first) = said.recv() {
        let mut last = first;
        while let Ok(next) = said.try_recv() {
            if !is_overtaken(&last, &next) {
                encode(&last, &[], &mut bytes);
            }
            last = next;
        }
        encode(&last, &[], &mut bytes);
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
        } => Some(*window),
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
}

#[derive(Default)]
struct Shown {
    frames: Frames,
    /// What the picture that has begun is besides its pixels.
    begun: Option<Begun>,
}

struct Begun {
    number: u64,
    scale: u32,
    opaque: bool,
    answers: u64,
}

impl Windows {
    fn hears(&mut self, message: FromGuest, bytes: &[u8]) -> io::Result<Option<Order>> {
        let has_bytes = matches!(
            message,
            FromGuest::Parts { .. }
                | FromGuest::Cursor {
                    cursor: Cursor::Picture { .. },
                    ..
                }
        );
        if !has_bytes && !bytes.is_empty() {
            return Err(wrong("there are bytes of no picture"));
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
            } => {
                if let Some(shown) = self.all.get_mut(&window) {
                    check_scale(scale)?;
                    shown.frames.begin(width, height)?;
                    shown.begun = Some(Begun {
                        number,
                        scale,
                        opaque,
                        answers,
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
        self.all.entry(about.window).or_default();
        Ok(Order::Window(about))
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
            says.send(message).unwrap();
        }
        drop(says);
        let mut bytes = Vec::new();
        write(&said, &mut bytes).unwrap();
        let mut decoder = Decoder::default();
        decoder.push(&bytes);
        let mut came = Vec::new();
        while let Some((message, _)) = decoder.take::<FromScreen>().unwrap() {
            came.push(message);
        }
        assert_eq!(came, [at(1, 2.), key, at(1, 3.), at(2, 4.)]);
    }
}
