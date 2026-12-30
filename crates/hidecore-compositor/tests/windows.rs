//! Programs, the compositor, and a screen without a screen.

#![cfg(target_os = "linux")]

mod program;
mod screen;

use std::time::{Duration, Instant};

use hidecore_desktop::{Button, Cursor, Edge, FromScreen, Pointer, Size, Wish};
use wayland_client::Proxy;
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use program::Program;
use screen::{Desk, screen};

const LINGER: Duration = Duration::from_secs(60);

/// Pixels that are all different, more or less, and hide nothing behind them.
fn colors(count: usize, seed: u32) -> Vec<u8> {
    let mut state = seed | 1;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state | 0xff00_0000
    };
    (0..count).flat_map(|_| next().to_le_bytes()).collect()
}

/// The rectangle of a picture with rows of `width` pixels.
fn cut(pixels: &[u8], width: usize, [x, y, wide, high]: [usize; 4]) -> Vec<u8> {
    let rows = pixels.chunks(width * 4).skip(y).take(high);
    rows.flat_map(|row| &row[x * 4..][..wide * 4])
        .copied()
        .collect()
}

#[test]
fn a_window_arrives_whole_and_then_only_what_is_new() {
    let mut desk = Desk::new(1, LINGER);
    let mut program = Program::new(&desk.display());
    let window = program.window("a\u{1b}[31m title\n");
    let (width, height) = (300_usize, 200_usize);
    let size = (300, 200);
    let mut pixels = colors(width * height, 7);
    // What is outside of these is a shadow.
    window.shell.set_window_geometry(20, 10, 250, 180);
    window.toplevel.set_min_size(100, 50);
    program.draw(&window.surface, size, &pixels);
    let number = desk.wait_for_window();
    let shown = &desk.windows[&number];
    let facts = shown.facts.as_ref().unwrap();
    assert_eq!(facts.title, "a[31m title");
    assert_eq!(facts.program, "org.example.Test");
    assert_eq!(facts.machine.as_deref(), Some("work"));
    let least = Size {
        width: 100,
        height: 50,
    };
    assert_eq!(
        (facts.least, facts.most, facts.has_own_bar),
        (Some(least), None, true)
    );
    assert_eq!(shown.canvas.size(), (250, 180));
    let inside = [20, 10, 250, 180];
    assert!(shown.canvas.pixels() == cut(&pixels, width, inside));

    // One pixel, though the program says that all of it is new.
    let place = (50 * width + 100) * 4;
    pixels[place] ^= 0xff;
    desk.windows.get_mut(&number).unwrap().bytes = 0;
    program.draw(&window.surface, size, &pixels);
    desk.until("the second picture", |desk| {
        desk.windows[&number].complete == 2
    });
    let shown = &desk.windows[&number];
    assert!(shown.canvas.pixels() == cut(&pixels, width, inside));
    assert!(shown.bytes < 500, "{} bytes for a pixel", shown.bytes);

    // Nothing is new: no picture comes, and the program may go on all the same.
    program.talk();
    let frames = program.heard.frames;
    desk.windows.get_mut(&number).unwrap().bytes = 0;
    program.draw(&window.surface, size, &pixels);
    desk.until_quiet(Duration::from_millis(200));
    program.talk();
    assert_eq!(desk.windows[&number].bytes, 0);
    assert_eq!(program.heard.frames, frames + 1);

    // One of the program's own inside it, that ends.
    let on = program.on(&window.surface, 30, 40);
    let small = colors(50 * 20, 9);
    let inner = on
        .data::<wayland_client::protocol::wl_surface::WlSurface>()
        .unwrap();
    program.draw(inner, (50, 20), &small);
    window.surface.commit();
    program.talk();
    desk.until("the inner one", |desk| desk.windows[&number].complete == 3);
    let mut both = pixels.clone();
    for (y, row) in small.chunks(50 * 4).enumerate() {
        both[((40 + y) * width + 30) * 4..][..50 * 4].copy_from_slice(row);
    }
    assert!(desk.windows[&number].canvas.pixels() == cut(&both, width, inside));
    on.destroy();
    inner.destroy();
    window.surface.commit();
    program.talk();
    desk.until("without it", |desk| desk.windows[&number].complete == 4);
    assert!(desk.windows[&number].canvas.pixels() == cut(&pixels, width, inside));

    // It hides, and is another window as it comes back.
    window.surface.attach(None, 0, 0);
    window.surface.commit();
    program.talk();
    desk.until("the end of it", |desk| desk.windows[&number].gone);
    window.surface.commit();
    program.talk();
    program.ack(&window);
    program.draw(&window.surface, size, &pixels);
    let again = desk.wait_for_window();
    assert!(again > number);
    assert!(desk.windows[&again].canvas.pixels() == cut(&pixels, width, inside));
    drop(program);
    desk.until("the end of the program", |desk| desk.windows[&again].gone);
}

#[test]
fn a_program_chooses_how_large_its_picture_is_seen() {
    let mut desk = Desk::new(2, LINGER);
    let mut program = Program::new(&desk.display());
    let window = program.window("one");
    let view = program.view(&window.surface);
    // It never heard of points, and somebody else says for it how many pixels are one.
    let (width, height) = (301_usize, 200_usize);
    let mut pixels = colors(width * height, 5);
    view.set_destination(151, 100);
    program.draw(&window.surface, (301, 200), &pixels);
    let number = desk.wait_for_window();
    let shown = &desk.windows[&number];
    assert_eq!((shown.scale, shown.canvas.size()), (2, (302, 200)));
    let seen =
        |desk: &Desk, part: [usize; 4]| cut(desk.windows[&number].canvas.pixels(), 302, part);
    assert!(seen(&desk, [0, 0, 301, 200]) == pixels);
    pixels[(120 * width + 300) * 4] ^= 0xff;
    program.draw(&window.surface, (301, 200), &pixels);
    desk.until("one new pixel", |desk| desk.windows[&number].complete == 2);
    assert!(seen(&desk, [0, 0, 301, 200]) == pixels);

    // A part of it, three times as large, with no new picture.
    view.set_source(10.0, 20.0, 50.0, 30.0);
    view.set_destination(150, 90);
    window.surface.commit();
    program.talk();
    desk.until("a part", |desk| desk.windows[&number].complete == 3);
    let shown = &desk.windows[&number];
    assert_eq!((shown.scale, shown.canvas.size()), (1, (150, 90)));
    let part = cut(&pixels, width, [10, 20, 50, 30]);
    let larger = |part: &[u8]| {
        let rows = part.chunks(50 * 4).flat_map(|row| {
            let row = row.chunks(4).flat_map(|pixel| pixel.repeat(3));
            row.collect::<Vec<_>>().repeat(3)
        });
        rows.collect::<Vec<_>>()
    };
    assert!(shown.canvas.pixels() == larger(&part));
    // One new pixel in that part, and one outside of it.
    pixels[(25 * width + 15) * 4] ^= 0xff;
    pixels[0] ^= 0xff;
    program.draw(&window.surface, (301, 200), &pixels);
    desk.until("the pixel", |desk| desk.windows[&number].complete == 4);
    let part = cut(&pixels, width, [10, 20, 50, 30]);
    assert!(desk.windows[&number].canvas.pixels() == larger(&part));

    // As it was drawn.
    view.destroy();
    window.surface.commit();
    program.talk();
    desk.until("all of it", |desk| desk.windows[&number].complete == 5);
    assert!(desk.windows[&number].canvas.pixels() == pixels);

    // More than there is, or a size without end: only the program itself has trouble.
    let view = program.view(&window.surface);
    view.set_destination(i32::MAX, i32::MAX);
    program.draw(&window.surface, (301, 200), &pixels);
    program.talk();
    view.set_source(300.0, 0.0, 2.0, 2.0);
    view.set_destination(10, 10);
    window.surface.commit();
    assert!(!program.try_talk());
    let mut other = Program::new(&desk.display());
    let window = other.window("two");
    other.draw(&window.surface, (30, 20), &colors(600, 1));
    desk.wait_for_window();
}

#[test]
fn a_question_is_answered_by_a_picture() {
    let mut desk = Desk::new(2, LINGER);
    let mut program = Program::new(&desk.display());
    let window = program.window("one");
    assert_eq!(program.heard.scale, 2);
    window.surface.set_buffer_scale(2);
    let pixels = colors(200 * 100, 3);
    program.draw(&window.surface, (200, 100), &pixels);
    let number = desk.wait_for_window();
    assert_eq!(
        (desk.windows[&number].scale, desk.windows[&number].answers),
        (2, 0)
    );
    let asked = desk.configure(number, Some((120, 60)), 2);
    while program.heard.asked.is_empty() {
        program.talk();
    }
    assert_eq!(program.heard.size, (120, 60));
    // Activated.
    assert_eq!(program.heard.states, [4]);
    program.ack(&window);
    let other = colors(240 * 120, 4);
    program.draw(&window.surface, (240, 120), &other);
    desk.until("the new size", |desk| desk.has_answer(number, asked));
    assert!(desk.windows[&number].canvas.pixels() == other);
    // It is so already: the answer comes without the program.
    let asked = desk.configure(number, Some((120, 60)), 2);
    desk.until("the answer", |desk| desk.has_answer(number, asked));
    assert!(desk.windows[&number].canvas.pixels() == other);
    // The program takes it, and looks the same.
    let asked = desk.configure(number, Some((121, 60)), 2);
    while program.heard.asked.is_empty() {
        program.talk();
    }
    program.ack(&window);
    window.surface.commit();
    program.talk();
    desk.until("the answer", |desk| desk.has_answer(number, asked));
    desk.say(&hidecore_desktop::FromScreen::Close { window: number });
    while !program.heard.is_closed {
        program.talk();
    }
}

#[test]
fn an_old_program_has_a_keyboard_too() {
    for version in [1, 4, 6, 7] {
        let mut desk = Desk::new(1, LINGER);
        let mut program = Program::knows(&desk.display(), version);
        let window = program.window("old");
        program.draw(&window.surface, (32, 32), &[7; 4096]);
        let number = desk.wait_for_window();
        let layout = &program.heard.layouts[0];
        assert!(layout.contains("xkb_keymap"), "{version}");
        // With Shift down as it gets the keys.
        desk.focus(Some(number), &[42]);
        desk.press(30);
        desk.until_quiet(Duration::from_millis(50));
        program.talk();
        let heard = &program.heard;
        assert_eq!(heard.keys, [(30, true), (30, false)], "{version}");
        assert_eq!(heard.keys_at, Some(window.surface.id()));
        assert_eq!(heard.held, [42]);
        // Another layout, while the keys are here.
        let mut keyboard = screen::keyboard();
        keyboard.keys.pop();
        desk.say(&FromScreen::Keyboard { keyboard });
        desk.until_quiet(Duration::from_millis(50));
        program.talk();
        assert_eq!(program.heard.layouts.len(), 2);
        desk.focus(None, &[]);
        desk.press(31);
        desk.until_quiet(Duration::from_millis(50));
        program.talk();
        assert!(!program.heard.has_focus);
        assert_eq!(program.heard.keys.len(), 2);
    }
}

#[test]
fn keys_and_the_mouse_go_to_one_window() {
    let mut desk = Desk::new(1, LINGER);
    let mut program = Program::new(&desk.display());
    let window = program.window("one");
    window.shell.set_window_geometry(10, 10, 80, 80);
    program.draw(&window.surface, (100, 100), &colors(10_000, 5));
    let number = desk.wait_for_window();
    desk.key(30, true);
    // Ctrl was down before the window had the keys, and what was pressed then is not told.
    desk.focus(Some(number), &[29]);
    desk.press(46);
    while program.heard.keys.len() < 2 {
        program.talk();
    }
    assert_eq!(program.heard.held, [29]);
    assert_eq!(program.heard.keys, [(46, true), (46, false)]);
    assert_eq!(program.heard.modifiers, 4);
    // The one that switches the program tells no end of it.
    desk.focus(None, &[]);
    while program.heard.has_focus {
        program.talk();
    }
    assert_eq!(program.heard.keys.len(), 2);
    desk.focus(Some(number), &[]);
    while !program.heard.has_focus {
        program.talk();
    }
    assert!(program.heard.held.is_empty());
    assert_eq!(program.heard.modifiers, 0);
    // No key has such a number.
    desk.press(5000);

    desk.point(number, Pointer::At { x: 5.0, y: 6.5 });
    let left = |down| Pointer::Button {
        button: Button::Left,
        down,
    };
    desk.point(number, left(true));
    // It holds on to the mouse as long as the button is down.
    desk.point(number, Pointer::At { x: 500.0, y: 6.5 });
    desk.point(
        number,
        Pointer::Scroll {
            x: 0.0,
            y: -30.0,
            fine: false,
        },
    );
    while program.heard.scrolled.is_empty() {
        program.talk();
    }
    assert_eq!(program.heard.at, Some((510.0, 16.5)));
    assert_eq!(program.heard.scrolled, [(-30.0, true)]);
    let (button, down, serial) = program.heard.buttons[0];
    assert_eq!((button, down), (0x110, true));
    let seat = program.heard.seat.clone().unwrap();
    window.toplevel.resize(&seat, serial, ResizeEdge::Right);
    window.toplevel.set_maximized();
    program.talk();
    desk.until("both wishes", |desk| {
        desk.windows[&number].wishes.len() == 2
    });
    let edge = Edge::Right;
    let wishes = [Wish::Resize { edge }, Wish::Maximize { on: true }];
    assert_eq!(desk.windows[&number].wishes, wishes);
    // From here on the button is the screen's. Without one that is down, there is nothing to pull.
    assert_eq!(program.heard.at, None);
    window.toplevel._move(&seat, serial);
    window.toplevel.set_minimized();
    program.talk();
    desk.until("the next wish", |desk| {
        desk.windows[&number].wishes.len() == 3
    });
    assert_eq!(desk.windows[&number].wishes[2], Wish::Minimize);
    let named =
        matches!(&desk.windows[&number].cursor, Some(Cursor::Named { name }) if name == "default");
    assert!(named, "{:?}", desk.windows[&number].cursor);
}

#[test]
fn a_program_draws_no_faster_than_the_screen_shows() {
    let mut desk = Desk::new(1, LINGER);
    desk.sees = false;
    let mut program = Program::new(&desk.display());
    let window = program.window("one");
    for seed in 0..5 {
        program.draw(&window.surface, (64, 64), &colors(4096, seed + 1));
        program.talk();
        desk.until_quiet(Duration::from_millis(50));
    }
    program.talk();
    let number = desk.any();
    // Two are on their way. The third waits, and the program with it.
    assert_eq!(desk.windows[&number].complete, 2);
    assert_eq!(program.heard.frames, 1);
    assert_eq!(program.heard.released, 5);
    let taken = |picture| hidecore_desktop::FromScreen::Taken {
        window: number,
        number: picture,
    };
    desk.say(&taken(1));
    desk.until("the last one", |desk| desk.windows[&number].complete == 3);
    assert!(desk.windows[&number].canvas.pixels() == colors(4096, 5));
    desk.say(&taken(3));
    while program.heard.frames < 5 {
        program.talk();
    }
}

#[test]
fn another_screen_gets_all_of_it() {
    let mut desk = Desk::new(1, LINGER);
    let mut program = Program::new(&desk.display());
    let window = program.window("one");
    let pixels = colors(200 * 200, 11);
    program.draw(&window.surface, (200, 200), &pixels);
    let number = desk.wait_for_window();
    desk.focus(Some(number), &[30]);
    desk.point(number, Pointer::At { x: 1.0, y: 1.0 });
    desk.configure(number, None, 1);
    desk.other_screen();
    assert_eq!(desk.wait_for_window(), number);
    let shown = &desk.windows[&number];
    assert_eq!((shown.complete, shown.answers), (1, 0));
    assert!(shown.canvas.pixels() == pixels);
    program.talk();
    assert!(!program.heard.has_focus && program.heard.at.is_none());
}

#[test]
fn a_program_is_never_without_a_screen() {
    let mut desk = Desk::new(2, LINGER);
    let mut program = Program::new(&desk.display());
    let window = program.window("one");
    program.draw(&window.surface, (200, 200), &colors(200 * 200, 11));
    desk.wait_for_window();
    program.talk();
    let mut has = |desk: &mut Desk, wanted: &[((i32, i32), i32)]| {
        desk.listen(Duration::from_millis(100));
        // It hears of a screen, asks about it, and only then has the answer.
        program.talk();
        program.talk();
        let screens: Vec<_> = program.heard.screens.values().copied().collect();
        assert_eq!(screens, wanted);
    };
    has(&mut desk, &[((2880, 1750), 2)]);
    desk.other_screen();
    has(&mut desk, &[((2880, 1750), 2)]);
    // A second one, the first one alone in another size, and then only the second.
    let (own, large) = (screen(1440, 875, 2), screen(2560, 1440, 1));
    for (screens, wanted) in [
        (
            vec![own, large],
            &[((2880, 1750), 2), ((2560, 1440), 1)][..],
        ),
        (vec![screen(1680, 1025, 2)], &[((3360, 2050), 2)]),
        (vec![large], &[((2560, 1440), 1)]),
    ] {
        desk.say(&FromScreen::Screens { screens });
        has(&mut desk, wanted);
    }
    assert_eq!(program.heard.counted, [1, 2, 1]);
}

#[test]
fn a_program_that_lies_ends_and_the_others_go_on() {
    let mut desk = Desk::new(1, LINGER);
    let mut good = Program::new(&desk.display());
    let window = good.window("good");
    good.draw(&window.surface, (64, 64), &colors(4096, 1));
    let number = desk.wait_for_window();

    // Its memory is shorter than it says, or gets shorter.
    let mut bad = Program::new(&desk.display());
    let own = bad.window("bad");
    let memory = bad.memory(4096);
    let buffer = bad.buffer(&memory, (32, 32), 128);
    rustix::fs::ftruncate(&memory.file, 100).unwrap();
    own.surface.attach(Some(&buffer), 0, 0);
    own.surface.damage(0, 0, i32::MAX, i32::MAX);
    own.surface.commit();
    assert!(!bad.try_talk());

    // Pictures that are not in it, or that nobody could keep.
    for (size, stride) in [
        ((32, 33), 128),
        ((32, 32), 124),
        ((0, 32), 128),
        ((-1, 32), 128),
        ((32, 32), -128),
        ((i32::MAX, i32::MAX), i32::MAX),
    ] {
        let mut bad = Program::new(&desk.display());
        let memory = bad.memory(4096);
        bad.buffer(&memory, size, stride);
        assert!(!bad.try_talk(), "{size:?}, {stride}");
    }

    // What is asked to be read as memory is none.
    let mut bad = Program::new(&desk.display());
    let (_other, pipe) = rustix::pipe::pipe().unwrap();
    bad.share(pipe);
    assert!(!bad.try_talk());

    // Places far away are allowed, and nowhere.
    let mut odd = Program::new(&desk.display());
    let own = odd.window(&"long ".repeat(700));
    own.shell.set_window_geometry(i32::MAX - 1, -5, 7, i32::MAX);
    let on = odd.on(&own.surface, i32::MIN, i32::MAX);
    let inner = on
        .data::<wayland_client::protocol::wl_surface::WlSurface>()
        .unwrap();
    odd.draw(inner, (8, 8), &colors(64, 2));
    odd.draw(&own.surface, (64, 64), &colors(4096, 2));
    odd.talk();
    desk.until("the odd one", |desk| {
        desk.windows
            .values()
            .filter(|shown| shown.complete > 0 && !shown.gone)
            .count()
            == 2
    });
    let shown = &desk.windows[&desk.any()];
    assert!(shown.canvas.size().0 <= 64, "{:?}", shown.canvas.size());
    assert_eq!(
        shown.facts.as_ref().unwrap().title.len(),
        hidecore_desktop::TEXT
    );

    let pixels = colors(4096, 3);
    good.draw(&window.surface, (64, 64), &pixels);
    desk.until("the good one", |desk| desk.windows[&number].complete == 2);
    assert!(desk.windows[&number].canvas.pixels() == pixels);
}

#[test]
fn it_ends_after_the_last_program() {
    let linger = Duration::from_secs(2);
    let mut desk = Desk::new(1, linger);
    // While there is one, it stays.
    let mut program = Program::new(&desk.display());
    std::thread::sleep(linger * 2);
    program.talk();
    drop(program);
    let since = Instant::now();
    assert!(desk.compositor.wait().unwrap().success());
    assert!(since.elapsed() > linger / 2);
}

/// A letter in one window, while another one sends whole pictures without end.
#[test]
fn a_letter_does_not_wait_for_a_page() {
    let mut desk = Desk::new(2, LINGER);
    let display = desk.display();
    let mut program = Program::new(&display);
    let window = program.window("letters");
    program.draw(&window.surface, (512, 512), &colors(512 * 512, 1));
    let number = desk.wait_for_window();
    let until = Instant::now() + Duration::from_secs(15);
    let busy = std::thread::spawn(move || {
        let mut program = Program::new(&display);
        let window = program.window("pages");
        // Nothing of them can be packed: 14 MB for each picture.
        let pages = [21, 22].map(|seed| colors(2560 * 1440, seed));
        for page in pages.iter().cycle() {
            if Instant::now() > until {
                break;
            }
            let frames = program.heard.frames;
            program.draw(&window.surface, (2560, 1440), page);
            while program.heard.frames == frames {
                program.talk();
            }
        }
    });
    let pages = |desk: &Desk| {
        let others = desk.windows.iter().filter(|(other, _)| **other != number);
        others.map(|(_, shown)| shown.complete).sum::<u64>()
    };
    desk.until("a page", |desk| pages(desk) > 1);
    let (begun, before) = (Instant::now(), pages(&desk));
    let mut pixels = colors(512 * 512, 1);
    let mut times = Vec::new();
    // The pages go on, too.
    while times.len() < 50 || pages(&desk) < before + 4 {
        let had = desk.windows[&number].complete;
        assert!(begun.elapsed() < screen::LIMIT);
        pixels[times.len() % 50 * 80] ^= 0xff;
        program.draw(&window.surface, (512, 512), &pixels);
        times.push(desk.until("the letter", |desk| desk.windows[&number].complete > had));
        for _ in 0..5 {
            desk.listen(Duration::from_millis(5));
        }
    }
    let seen = pages(&desk) - before;
    times.sort();
    println!(
        "a letter took {:?}, the slowest of {} {:?}, beside {seen} pages in {:?}",
        times[times.len() / 2],
        times.len(),
        times[times.len() - 1],
        begun.elapsed()
    );
    assert!(
        times[times.len() / 2] < Duration::from_millis(100),
        "{times:?}"
    );
    drop(desk);
    let _ = busy.join();
}
