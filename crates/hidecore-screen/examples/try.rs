//! Shows windows of a compositor that is none, and tries them with keys and a mouse that are none
//! either: what a program in the VM would hear is looked at. It takes the keyboard for some seconds.
//!
//! With the argument `clipboard` it tries that as well, and what was in it is lost.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc::{self, Receiver};
    use std::time::{Duration, Instant};

    use dispatch2::DispatchQueue;
    use hidecore_desktop::picture::{PIXEL, pack};
    use hidecore_desktop::wire::{Decoder, encode};
    use hidecore_desktop::{
        Button, Cursor, Edge, FromGuest, FromScreen, Place, Pointer, Size, VERSION, Window, Wish,
    };
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType};
    use objc2_foundation::{NSPoint, NSString};

    pub fn main() {
        let (ours, theirs) = UnixStream::pair().expect("two ends");
        std::thread::spawn(move || {
            let went = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                Compositor::new(ours).runs();
            }));
            std::process::exit(i32::from(went.is_err()));
        });
        let Err(error) = hidecore_screen::show(theirs);
        panic!("{error}");
    }

    struct Compositor {
        to: UnixStream,
        came: Receiver<FromScreen>,
        /// The bytes of what is pasted.
        pasted: Receiver<Vec<u8>>,
        /// What was not looked at yet.
        waits: Vec<FromScreen>,
        number: u64,
        scale: u32,
    }

    impl Compositor {
        fn new(stream: UnixStream) -> Self {
            let mut from = stream.try_clone().expect("a second one");
            let (heard, came) = mpsc::channel();
            let (pastes, pasted) = mpsc::channel();
            std::thread::spawn(move || {
                let (mut decoder, mut room) = (Decoder::default(), [0; 4096]);
                loop {
                    let read = from.read(&mut room).expect("it goes on");
                    decoder.push(&room[..read]);
                    while let Some((message, bytes)) = decoder.take().expect("it is one") {
                        if !bytes.is_empty() {
                            let _ = pastes.send(bytes.to_vec());
                        }
                        let _ = heard.send(message);
                    }
                }
            });
            Self {
                to: stream,
                came,
                pasted,
                waits: Vec::new(),
                number: 0,
                scale: 1,
            }
        }

        fn says(&mut self, message: &FromGuest) {
            self.sends(message, &[]);
        }

        fn sends(&mut self, message: &FromGuest, bytes: &[u8]) {
            let mut all = Vec::new();
            encode(message, bytes, &mut all);
            self.to.write_all(&all).expect("it is heard");
        }

        /// The first of what came that is so. The others are forgotten.
        fn hears<T>(&mut self, what: &str, is: impl Fn(&FromScreen) -> Option<T>) -> T {
            let until = Instant::now() + Duration::from_secs(5);
            loop {
                let left = until.saturating_duration_since(Instant::now());
                match self.came.recv_timeout(left) {
                    Ok(message) => {
                        if let Some(found) = is(&message) {
                            println!("ok      {what}");
                            return found;
                        }
                        self.waits.push(message);
                    }
                    Err(_) => panic!("not heard: {what}; but {:#?}", self.waits),
                }
            }
        }

        /// One color all over, or a stripe of it.
        fn draws(&mut self, window: u32, size: Size, rows: [u32; 2], color: [u8; 4], answers: u64) {
            self.draws_at(window, size, rows, color, answers, None);
        }

        fn draws_at(
            &mut self,
            window: u32,
            size: Size,
            rows: [u32; 2],
            color: [u8; 4],
            answers: u64,
            place: Option<Place>,
        ) {
            self.number += 1;
            let number = self.number;
            let (width, height) = (size.width * self.scale, size.height * self.scale);
            let row = width as usize * PIXEL;
            self.says(&FromGuest::Picture {
                window,
                number,
                width,
                height,
                scale: self.scale,
                opaque: color[3] == 255,
                answers,
                place,
            });
            let whole = color.repeat((width * 16) as usize);
            for y in (rows[0] * self.scale..rows[1] * self.scale).step_by(16) {
                let high = 16.min(height - y);
                let mut bytes = Vec::new();
                let mut part = pack(&whole, row, [0, 0, width, high], &mut bytes);
                part.y = y;
                let parts = vec![part];
                self.sends(&FromGuest::Parts { window, parts }, &bytes);
            }
            self.says(&FromGuest::Complete { window, number });
        }

        fn taken(&mut self, window: u32) {
            let number = self.number;
            self.hears(&format!("picture {number} was taken"), |message| {
                (*message == FromScreen::Taken { window, number }).then_some(())
            });
        }

        fn runs(&mut self) {
            let (screens, keyboard) = self.hears("hello", |message| match message {
                FromScreen::Hello {
                    screens, keyboard, ..
                } => Some((screens.clone(), keyboard.clone())),
                _ => None,
            });
            println!("{screens:?}, {} keys", keyboard.keys.len());
            self.scale = screens[0].scale;
            self.says(&FromGuest::Hello { version: VERSION });
            let size = |width, height| Size { width, height };
            let about = |window, title: &str, parent, has_own_bar| {
                FromGuest::Window(Window {
                    window,
                    machine: Some("trial".to_owned()),
                    program: "org.example.Trial".to_owned(),
                    title: title.to_owned(),
                    parent,
                    is_menu: false,
                    has_own_bar,
                    least: Some(size(200, 100)),
                    most: None,
                })
            };
            let (one, two) = (1, 2);
            let blue = [120, 60, 30, 255];
            self.says(&about(one, "A window that is tried", None, false));
            self.draws(one, size(500, 300), [0, 300], blue, 0);
            self.hears("it has the focus", |message| match message {
                FromScreen::Focus { window, .. } => (*window == Some(one)).then_some(()),
                _ => None,
            });
            self.taken(one);
            std::thread::sleep(Duration::from_millis(300));
            is_so("the title", |app| {
                let title = app.keyWindow().map(|window| window.title().to_string());
                title.as_deref() == Some("A window that is tried — trial")
            });
            is_so("its size", |app| {
                let window = app.keyWindow().expect("one");
                let content = window.contentRectForFrameRect(window.frame());
                content.size.width == 500. && content.size.height == 300.
            });

            // It may have been said before the focus, or after.
            let is_room = |message: &FromScreen| match message {
                FromScreen::Room { window, room } => (*window == one).then_some(*room),
                _ => None,
            };
            let room = self.waits.iter().find_map(is_room);
            let room = room.unwrap_or_else(|| self.hears("the room for its menus", is_room));
            println!("        {room:?}");
            assert!(room.x <= 0 && room.y <= 0 && room.width > 500 && room.height > 300);

            self.is_drawn_fast(one, size(500, 300));
            self.has_menus(one);
            if std::env::args().nth(1).as_deref() == Some("clipboard") {
                self.copies_and_pastes();
            }

            // A letter, a shortcut, and one key that is let go while ⌘ is down.
            press(0, "a", NSEventModifierFlags::empty(), true);
            press(0, "a", NSEventModifierFlags::empty(), false);
            self.key(30, true);
            self.key(30, false);
            press(8, "c", NSEventModifierFlags::Command, true);
            self.key(46, true);
            press(8, "c", NSEventModifierFlags::Command, false);
            self.key(46, false);

            // The mouse, from the top left.
            mouse(NSEventType::LeftMouseDown, 40., 50.);
            self.hears("the mouse is there", |message| match message {
                FromScreen::Pointer {
                    pointer: Pointer::At { x, y },
                    ..
                } => ((*x, *y) == (40., 50.)).then_some(()),
                _ => None,
            });
            self.button(true);
            mouse(NSEventType::LeftMouseUp, 40., 50.);
            self.button(false);
            for name in ["text", "nwse-resize", "ew-resize", "no-such-thing"] {
                let cursor = Cursor::Named {
                    name: name.to_owned(),
                };
                self.says(&FromGuest::Cursor {
                    window: one,
                    cursor,
                });
            }

            // The program makes itself larger, and is not told so again.
            self.draws(one, size(560, 340), [0, 340], blue, u64::MAX);
            self.taken(one);
            is_so("the program's own size", |app| {
                let window = app.keyWindow().expect("one");
                let content = window.contentRectForFrameRect(window.frame());
                content.size.width == 560. && content.size.height == 340.
            });

            // It is made as large as the screen, and back.
            self.wishes(one, Wish::Maximize { on: true });
            let large = self.configured("maximized", |wanted| wanted.maximized);
            self.draws(one, large.size, [0, large.size.height], blue, large.number);
            self.taken(one);
            self.is_drawn_fast(one, large.size);
            self.wishes(one, Wish::Maximize { on: false });
            let small = self.configured("as before", |wanted| !wanted.maximized);
            assert_eq!(small.size, size(560, 340));
            self.draws(one, small.size, [0, 340], blue, small.number);
            self.taken(one);

            // A dialog that draws its own bar, see-through at the corners, and is pulled by its edge.
            self.says(&about(two, "Really?", Some(one), true));
            self.draws(two, size(300, 160), [0, 160], [40, 40, 200, 255], 0);
            self.hears("the dialog has the focus", |message| match message {
                FromScreen::Focus { window, .. } => (*window == Some(two)).then_some(()),
                _ => None,
            });
            self.taken(two);
            is_so("it belongs to the other", |app| {
                let window = app.keyWindow().expect("one");
                window.parentWindow().is_some() && window.frame().size.width == 300.
            });
            mouse(NSEventType::LeftMouseDown, 150., 80.);
            self.button(true);
            let edge = Edge::Right;
            self.wishes(two, Wish::Resize { edge });
            std::thread::sleep(Duration::from_millis(100));
            mouse(NSEventType::LeftMouseDragged, 150., 80.);
            mouse(NSEventType::LeftMouseUp, 150., 80.);
            std::thread::sleep(Duration::from_millis(200));
            press(12, "q", NSEventModifierFlags::empty(), true);
            press(12, "q", NSEventModifierFlags::empty(), false);
            self.key(16, true);
            self.key(16, false);

            self.says(&FromGuest::Gone { window: two });
            self.hears("the focus is back", |message| match message {
                FromScreen::Focus { window, .. } => (*window == Some(one)).then_some(()),
                _ => None,
            });
            on_main(|app| {
                app.keyWindow().expect("one").performClose(None);
            });
            self.hears("it is to be closed", |message| {
                (*message == FromScreen::Close { window: one }).then_some(())
            });
            self.says(&FromGuest::Gone { window: one });
            std::thread::sleep(Duration::from_millis(400));
            is_so("nothing is left", |app| {
                app.windows().iter().all(|window| !window.isVisible())
            });
        }

        /// A menu, and one that was opened from it, which are closed as the user turns elsewhere.
        fn has_menus(&mut self, window: u32) {
            let (first, second) = (10, 11);
            let size = Size {
                width: 160,
                height: 24,
            };
            let about = |window, parent| {
                FromGuest::Window(Window {
                    window,
                    machine: Some("trial".to_owned()),
                    program: String::new(),
                    title: String::new(),
                    parent: Some(parent),
                    is_menu: true,
                    has_own_bar: true,
                    least: None,
                    most: None,
                })
            };
            let gray = [230, 230, 230, 255];
            let mut opens = |menu, parent, x, y| {
                self.says(&about(menu, parent));
                let place = Some(Place { x, y });
                self.draws_at(menu, size, [0, 24], gray, 0, place);
                self.taken(menu);
            };
            // One of them begins above and left of the window's content.
            opens(first, window, -20, -10);
            opens(second, first, 160, 12);
            std::thread::sleep(Duration::from_millis(200));
            is_so("both menus are where they are to be", |app| {
                let key = app.keyWindow().expect("one");
                let content = key.contentRectForFrameRect(key.frame());
                let (left, top) = (content.origin.x, content.origin.y + content.size.height);
                let mut place = (left, top);
                let mut next = key.childWindows();
                for (x, y) in [(-20., -10.), (160., 12.)] {
                    let Some(menu) = next.and_then(|menus| menus.firstObject()) else {
                        return false;
                    };
                    place = (place.0 + x, place.1 - y);
                    let frame = menu.frame();
                    if (frame.origin.x, frame.origin.y + frame.size.height) != place
                        || (frame.size.width, frame.size.height) != (160., 24.)
                    {
                        return false;
                    }
                    next = menu.childWindows();
                }
                true
            });
            is_so("the window below keeps the keys", |app| {
                let title = app.keyWindow().map(|window| window.title().to_string());
                title.as_deref() == Some("A window that is tried — trial")
            });
            // On its title bar, of which no program hears.
            mouse(NSEventType::LeftMouseDown, 250., -10.);
            mouse(NSEventType::LeftMouseUp, 250., -10.);
            self.hears("the menus are to be closed", |message| {
                (*message == FromScreen::Close { window: first }).then_some(())
            });
            self.says(&FromGuest::Gone { window: second });
            self.says(&FromGuest::Gone { window: first });
            std::thread::sleep(Duration::from_millis(200));
            is_so("no menu is left", |app| {
                let key = app.keyWindow().expect("one");
                key.childWindows().is_none_or(|menus| menus.is_empty())
            });
        }

        fn copies_and_pastes(&mut self) {
            let text = "Olá, ".repeat(100_000);
            let pieces: Vec<_> = text.as_bytes().chunks(200_000).collect();
            for (at, piece) in pieces.iter().enumerate() {
                let last = at + 1 == pieces.len();
                self.sends(&FromGuest::Copied { number: 1, last }, piece);
            }
            self.says(&FromGuest::Paste { number: 5 });
            self.hears("what was copied is pasted", |message| match message {
                FromScreen::Pasted { number, last } => (*number == 5 && *last).then_some(()),
                _ => None,
            });
            let pasted: Vec<_> = self.pasted.try_iter().flatten().collect();
            assert!(pasted == text.as_bytes(), "it is the same text");
            println!("ok      it is the same text");
        }

        /// As a program does that draws anew as soon as it may.
        fn is_drawn_fast(&mut self, window: u32, size: Size) {
            const PICTURES: u32 = 90;
            let row = (size.width * self.scale) as usize * PIXEL;
            let strips: Vec<_> = (0..8).map(|seed| written(row, seed)).collect();
            for (what, strips) in [("of one color", None), ("full of text", Some(&strips))] {
                let mut longest = Duration::ZERO;
                let from = Instant::now();
                for picture in 0..PICTURES {
                    let began = Instant::now();
                    match strips {
                        None => {
                            let color = [(picture * 2) as u8, 90, 40, 255];
                            self.draws(window, size, [0, size.height], color, 0);
                        }
                        Some(strips) => self.draws_text(window, size, strips, picture as usize),
                    }
                    let number = self.number;
                    loop {
                        let heard = self.came.recv_timeout(Duration::from_secs(5));
                        if heard.expect("it is taken") == (FromScreen::Taken { window, number }) {
                            break;
                        }
                    }
                    longest = longest.max(began.elapsed());
                }
                let rate = f64::from(PICTURES) / from.elapsed().as_secs_f64();
                let (width, height) = (size.width, size.height);
                println!(
                    "ok      {width}x{height} {what}: {rate:.1} whole pictures a second, the longest took {longest:?}"
                );
            }
        }

        /// As a page that is scrolled.
        fn draws_text(&mut self, window: u32, size: Size, strips: &[Vec<u8>], first: usize) {
            self.number += 1;
            let number = self.number;
            let (width, height) = (size.width * self.scale, size.height * self.scale);
            self.says(&FromGuest::Picture {
                window,
                number,
                width,
                height,
                scale: self.scale,
                opaque: true,
                answers: 0,
                place: None,
            });
            for (at, y) in (0..height).step_by(STRIP).enumerate() {
                let high = (STRIP as u32).min(height - y);
                let mut bytes = Vec::new();
                let strip = &strips[(first + at) % strips.len()];
                let row = width as usize * PIXEL;
                let mut part = pack(strip, row, [0, 0, width, high], &mut bytes);
                part.y = y;
                let parts = vec![part];
                self.sends(&FromGuest::Parts { window, parts }, &bytes);
            }
            self.says(&FromGuest::Complete { window, number });
        }

        fn key(&mut self, key: u32, pressed: bool) {
            self.hears(&format!("key {key}, {pressed}"), |message| match message {
                FromScreen::Key { code, down, .. } => {
                    ((*code, *down) == (key, pressed)).then_some(())
                }
                _ => None,
            });
        }

        fn button(&mut self, pressed: bool) {
            self.hears(&format!("the button, {pressed}"), |message| match message {
                FromScreen::Pointer {
                    pointer:
                        Pointer::Button {
                            button: Button::Left,
                            down,
                        },
                    ..
                } => (*down == pressed).then_some(()),
                _ => None,
            });
        }

        fn wishes(&mut self, window: u32, wish: Wish) {
            self.says(&FromGuest::Wish { window, wish });
        }

        fn configured(&mut self, what: &str, is: impl Fn(&Wanted) -> bool) -> Wanted {
            self.hears(what, |message| match message {
                FromScreen::Configure {
                    number,
                    size,
                    maximized,
                    ..
                } => {
                    let wanted = Wanted {
                        number: *number,
                        size: size.expect("it has one"),
                        maximized: *maximized,
                    };
                    is(&wanted).then_some(wanted)
                }
                _ => None,
            })
        }
    }

    struct Wanted {
        number: u64,
        size: Size,
        maximized: bool,
    }

    /// Rows of a strip.
    const STRIP: usize = 16;

    /// What has letters' share of dark pixels, soft edges and gaps.
    fn written(row: usize, seed: u32) -> Vec<u8> {
        let (mut any, mut pixels) = (seed + 1, Vec::new());
        while pixels.len() < row * STRIP {
            any = any.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let gray = (any >> 24) as u8;
            let gap = 2 + (any >> 8) as usize % 12;
            pixels.extend([gray, gray, gray, 255]);
            pixels.extend([30, 30, 30, 255].repeat(1 + (any >> 16) as usize % 3));
            pixels.extend([250, 250, 250, 255].repeat(gap));
        }
        pixels.truncate(row * STRIP);
        pixels
    }

    fn on_main<T: Send>(what: impl FnOnce(&NSApplication) -> T + Send) -> T {
        let mut out = None;
        DispatchQueue::main().exec_sync(|| {
            let main = MainThreadMarker::new().expect("it is");
            out = Some(what(&NSApplication::sharedApplication(main)));
        });
        out.expect("it ran")
    }

    fn is_so(what: &str, is: impl Fn(&NSApplication) -> bool + Send + Sync) {
        assert!(on_main(&is), "{what}");
        println!("ok      {what}");
    }

    fn press(code: u16, letter: &'static str, flags: NSEventModifierFlags, down: bool) {
        on_main(move |app| {
            let letter = NSString::from_str(letter);
            let kind = if down {
                NSEventType::KeyDown
            } else {
                NSEventType::KeyUp
            };
            let window = app.keyWindow().expect("one").windowNumber();
            let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                kind, NSPoint::ZERO, flags, 1., window, None, &letter, &letter, false, code,
            );
            app.postEvent_atStart(&event.expect("one"), false);
        });
    }

    /// From the content's top left.
    fn mouse(kind: NSEventType, x: f64, y: f64) {
        on_main(move |app| {
            let window = app.keyWindow().expect("one");
            let content = window.contentRectForFrameRect(window.frame()).size;
            let at = NSPoint::new(x, content.height - y);
            let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                kind, at, NSEventModifierFlags::empty(), 1., window.windowNumber(), None, 0, 1, 1.,
            );
            app.postEvent_atStart(&event.expect("one"), false);
        });
    }
}
