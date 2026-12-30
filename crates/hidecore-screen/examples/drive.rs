//! `hidecore-screen` that also does what it is told, to try real Linux programs with keys and a mouse
//! that are none. In a trial hideCore it takes the place of the program in `Linux Programs.app`.
//!
//! It listens at `~/.hidecore/run/drive.sock`: a line for each thing to do, and one or more in answer.
//! Nothing it does reaches another program, or needs to be allowed by the user.
//!
//! ```text
//! list                        its windows: number, place, size, parent, title
//! click WINDOW X Y [right]    from the top left of what is in the window
//! down | move | drag | up WINDOW X Y [right]
//! scroll WINDOW X Y ROWS
//! type WORDS…                 letters, digits, spaces and some signs, with the layout of the U.S.
//! key CODE [shift] [control] [option] [command]     as macOS counts keys
//! size WINDOW WIDTH HEIGHT
//! picture WINDOW FILE         a TIFF
//! ```

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::fmt::Write as _;
    use std::io::{BufRead, BufReader, Write};
    use std::os::fd::AsFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::time::Duration;

    use dispatch2::DispatchQueue;
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSScreen, NSWindow,
    };
    use objc2_core_graphics::{CGEvent, CGScrollEventUnit};
    use objc2_foundation::{NSPoint, NSSize, NSString};

    pub fn main() {
        let stream = std::io::stdin().as_fd().try_clone_to_owned();
        let stream = UnixStream::from(stream.expect("the compositor"));
        let home = std::env::home_dir().expect("a home folder");
        let socket = home.join(".hidecore/run/drive.sock");
        let _ = std::fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).expect("a socket");
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let mut answers = client.try_clone().expect("a second one");
                for line in BufReader::new(client).lines().map_while(Result::ok) {
                    let answer = does(&line).unwrap_or_else(|| format!("not understood: {line}"));
                    if writeln!(answers, "{answer}").is_err() {
                        break;
                    }
                }
            }
        });
        let Err(error) = hidecore_screen::show(stream);
        panic!("{error}");
    }

    fn does(line: &str) -> Option<String> {
        let (what, rest) = line.split_once(' ').unwrap_or((line, ""));
        let words: Vec<_> = rest.split_whitespace().collect();
        let number = |at: usize| words.get(at)?.parse::<f64>().ok();
        let is_right = words.contains(&"right");
        let of = |left, right| if is_right { right } else { left };
        let (down, up) = (
            of(NSEventType::LeftMouseDown, NSEventType::RightMouseDown),
            of(NSEventType::LeftMouseUp, NSEventType::RightMouseUp),
        );
        match what {
            "list" => return Some(list()),
            "type" => rest.chars().try_for_each(types)?,
            "key" => {
                let code = words.first()?.parse().ok()?;
                let mut flags = NSEventModifierFlags::empty();
                for word in &words[1..] {
                    flags |= changing().iter().find(|(name, ..)| name == word)?.2;
                }
                press(code, flags);
            }
            "click" | "down" | "up" | "move" | "drag" => {
                let (window, x, y) = (number(0)? as isize, number(1)?, number(2)?);
                let kinds = match what {
                    "click" => vec![NSEventType::MouseMoved, down, up],
                    "down" => vec![NSEventType::MouseMoved, down],
                    "up" => vec![up],
                    "move" => vec![NSEventType::MouseMoved],
                    _ => vec![of(
                        NSEventType::LeftMouseDragged,
                        NSEventType::RightMouseDragged,
                    )],
                };
                for kind in kinds {
                    mouse(window, kind, x, y)?;
                    std::thread::sleep(Duration::from_millis(30));
                }
            }
            "scroll" => scrolls(
                number(0)? as isize,
                number(1)?,
                number(2)?,
                number(3)? as i32,
            )?,
            "size" => {
                let (window, size) = (number(0)? as isize, NSSize::new(number(1)?, number(2)?));
                with(window, move |_, window| window.setContentSize(size))?;
            }
            "picture" => {
                let window = number(0)? as isize;
                let file = rest.split_once(' ')?.1.to_owned();
                let bytes = with(window, |_, window| {
                    let view = window.contentView()?;
                    let all = view.bounds();
                    let picture = view.bitmapImageRepForCachingDisplayInRect(all)?;
                    view.cacheDisplayInRect_toBitmapImageRep(all, &picture);
                    Some(picture.TIFFRepresentation()?.to_vec())
                })??;
                std::fs::write(file, bytes).ok()?;
            }
            _ => return None,
        }
        Some("ok".to_owned())
    }

    fn list() -> String {
        on_main(|app| {
            let mut all = String::new();
            for window in app.windows().iter().filter(|window| window.isVisible()) {
                let (frame, inner) = (
                    window.frame(),
                    window.contentRectForFrameRect(window.frame()),
                );
                let parent = window
                    .parentWindow()
                    .map_or(0, |parent| parent.windowNumber());
                let _ = write!(
                    all,
                    "{}{} at {},{} size {}x{} parent {parent}{} {:?}",
                    if all.is_empty() { "" } else { "\n" },
                    window.windowNumber(),
                    frame.origin.x,
                    frame.origin.y,
                    inner.size.width,
                    inner.size.height,
                    if window.isKeyWindow() { " key" } else { "" },
                    window.title().to_string(),
                );
            }
            if all.is_empty() { "none".into() } else { all }
        })
    }

    /// Their names, their keys and their flags.
    fn changing() -> [(&'static str, u16, NSEventModifierFlags); 4] {
        [
            ("shift", 56, NSEventModifierFlags::Shift),
            ("control", 59, NSEventModifierFlags::Control),
            ("option", 58, NSEventModifierFlags::Option),
            ("command", 55, NSEventModifierFlags::Command),
        ]
    }

    fn types(letter: char) -> Option<()> {
        /// In the order of their codes, plain and with Shift. A space is a key without a letter.
        const PLAIN: &str = "asdfhgzxcv\0bqweryt123465=97-80]ou[ip\rlj'k;\\,/nm.\t `";
        const SHIFT: &str = "ASDFHGZXCV\0BQWERYT!@#$^%+(&_*)}OU{IP\0LJ\"K:|<?NM>\0\0~";
        if letter == ' ' {
            press(49, NSEventModifierFlags::empty());
            return Some(());
        }
        let at = |signs: &str| signs.chars().position(|sign| sign == letter);
        let (code, flags) = match at(PLAIN) {
            Some(code) => (code, NSEventModifierFlags::empty()),
            None => (at(SHIFT)?, NSEventModifierFlags::Shift),
        };
        press(code as u16, flags);
        Some(())
    }

    /// With the keys that change it, as a hand does.
    fn press(code: u16, flags: NSEventModifierFlags) {
        let mut held = NSEventModifierFlags::empty();
        let keys = changing().into_iter();
        let keys: Vec<_> = keys.filter(|(_, _, flag)| flags.contains(*flag)).collect();
        for (_, key, flag) in &keys {
            held |= *flag;
            key_event(NSEventType::FlagsChanged, *key, held);
        }
        key_event(NSEventType::KeyDown, code, held);
        key_event(NSEventType::KeyUp, code, held);
        for (_, key, flag) in keys.iter().rev() {
            held.remove(*flag);
            key_event(NSEventType::FlagsChanged, *key, held);
        }
    }

    fn key_event(kind: NSEventType, code: u16, flags: NSEventModifierFlags) {
        on_main(move |app| {
            let window = app.keyWindow().map_or(0, |window| window.windowNumber());
            // The window goes by the key's code alone.
            let none = NSString::new();
            let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                kind, NSPoint::ZERO, flags, now(), window, None, &none, &none, false, code,
            );
            app.postEvent_atStart(&event.expect("one"), false);
        });
        std::thread::sleep(Duration::from_millis(8));
    }

    fn mouse(window: isize, kind: NSEventType, x: f64, y: f64) -> Option<()> {
        with(window, move |app, window| {
            let inner = window.contentRectForFrameRect(window.frame()).size;
            let at = NSPoint::new(x, inner.height - y);
            let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                kind, at, NSEventModifierFlags::empty(), now(), window.windowNumber(), None, 0, 1, 1.,
            );
            let event = event.expect("one");
            // The Mac tells of moves by the real pointer's way over the window.
            match (kind, window.contentView()) {
                (NSEventType::MouseMoved, Some(view)) => view.mouseMoved(&event),
                _ => app.postEvent_atStart(&event, false),
            }
        })
    }

    /// Down, by rows of a wheel.
    fn scrolls(window: isize, x: f64, y: f64, rows: i32) -> Option<()> {
        with(window, move |_, window| {
            let event =
                CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Line, 1, -rows, 0, 0);
            // Such an event has no window, and says its place on the screen, from the bottom. The view
            // takes it for one in the window.
            let screens = NSScreen::screens(window.mtm());
            let high = screens.firstObject()?.frame().size.height;
            let inner = window.contentRectForFrameRect(window.frame()).size.height;
            CGEvent::set_location(event.as_deref(), NSPoint::new(x, high - (inner - y)));
            window
                .contentView()?
                .scrollWheel(&*NSEvent::eventWithCGEvent(&*event?)?);
            Some(())
        })?
    }

    fn now() -> f64 {
        objc2_foundation::NSProcessInfo::processInfo().systemUptime()
    }

    fn with<T: Send>(
        number: isize,
        what: impl FnOnce(&NSApplication, &NSWindow) -> T + Send,
    ) -> Option<T> {
        on_main(move |app| {
            let window: Retained<NSWindow> = app.windowWithWindowNumber(number)?;
            Some(what(app, &window))
        })
    }

    fn on_main<T: Send>(what: impl FnOnce(&NSApplication) -> T + Send) -> T {
        let mut out = None;
        DispatchQueue::main().exec_sync(|| {
            let main = MainThreadMarker::new().expect("it is");
            out = Some(what(&NSApplication::sharedApplication(main)));
        });
        out.expect("it ran")
    }
}
