//! Text that is copied and pasted between programs and the Mac.
#![cfg(target_os = "linux")]

mod program;
mod screen;

use std::io::Read;
use std::os::fd::AsFd;
use std::time::Duration;

use hidecore_desktop::{CLIPBOARD, FromScreen};
use program::{Own, Program, all_of};
use screen::Desk;

const LINGER: Duration = Duration::from_secs(30);
const TEXT: &str = "text/plain;charset=utf-8";

fn one_window(desk: &mut Desk, program: &mut Program) -> (Own, u32) {
    let before = desk.shown().len();
    let window = program.window("one");
    program.draw(&window.surface, (20, 10), &[255; 800]);
    desk.until("a window", |desk| desk.shown().len() > before);
    (window, *desk.shown().last().unwrap())
}

fn has(desk: &mut Desk, has_text: bool) {
    desk.say(&FromScreen::Clipboard { has_text });
}

fn focus(desk: &mut Desk, window: Option<u32>, programs: &mut [&mut Program]) {
    desk.focus(window, &[]);
    settles(desk, programs);
}

fn settles(desk: &mut Desk, programs: &mut [&mut Program]) {
    desk.until_quiet(Duration::from_millis(50));
    for program in programs {
        program.talk();
    }
}

#[test]
fn what_a_program_copies_is_the_macs() {
    let mut desk = Desk::new(1, LINGER);
    let mut program = Program::new(&desk.display());
    let (_window, number) = one_window(&mut desk, &mut program);
    // Without the focus nobody hears of it.
    program.copies(&[TEXT], Some(b"secretly"));
    settles(&mut desk, &mut [&mut program]);
    focus(&mut desk, Some(number), &mut [&mut program]);

    let copies = |desk: &mut Desk, program: &mut Program, kinds: &[&str], text: &[u8]| {
        program.copies(kinds, Some(text));
        for _ in 0..20 {
            program.talk();
            desk.listen(Duration::from_millis(20));
        }
    };
    let long = "Olá, 世界! ".repeat(100_000);
    let kinds = ["image/png", "text/plain", TEXT];
    copies(&mut desk, &mut program, &kinds, "Olá".as_bytes());
    copies(&mut desk, &mut program, &["UTF8_STRING"], long.as_bytes());
    copies(&mut desk, &mut program, &["image/png"], b"a picture");
    copies(&mut desk, &mut program, &["text/plain"], b"caf\xe9");
    desk.until("all of it", |desk| desk.copied.len() == 3);
    assert_eq!(desk.copied, ["Olá", &long, "caf\u{fffd}"]);
    assert_eq!(desk.not_copied, 0);
    // One that is too long is not cut, and the user is told.
    let too_long = vec![b'a'; CLIPBOARD + 1];
    copies(&mut desk, &mut program, &[TEXT], &too_long);
    desk.until("it is too long", |desk| desk.not_copied == 1);
    assert_eq!(desk.copied.len(), 3);
}

#[test]
fn what_a_program_without_a_window_copied_before_is_the_macs() {
    let mut desk = Desk::new(1, LINGER);
    let mut program = Program::new(&desk.display());
    let (window, number) = one_window(&mut desk, &mut program);
    focus(&mut desk, Some(number), &mut [&mut program]);
    program.copies(&[TEXT], Some("Olá".as_bytes()));
    window.toplevel.destroy();
    window.shell.destroy();
    window.surface.destroy();
    program.talk();
    program.talk();
    desk.until("the Mac has it", |desk| desk.copied == ["Olá"]);
    assert!(desk.windows[&number].gone);
}

#[test]
fn a_program_that_does_not_give_what_it_copied_keeps_nobody() {
    let mut desk = Desk::new(1, LINGER);
    let mut program = Program::new(&desk.display());
    let (_window, number) = one_window(&mut desk, &mut program);
    focus(&mut desk, Some(number), &mut [&mut program]);
    program.copies(&[TEXT], None);
    program.talk();
    program.talk();
    desk.until("nobody waits any longer", |desk| desk.not_copied == 1);
    program.copies(&[TEXT], Some(b"now"));
    program.talk();
    program.talk();
    desk.until("the next one", |desk| desk.copied == ["now"]);
}

#[test]
fn a_program_with_the_focus_pastes_what_the_mac_has() {
    let mut desk = Desk::new(1, LINGER);
    let mut program = Program::new(&desk.display());
    let mut other = Program::new(&desk.display());
    let (_window, number) = one_window(&mut desk, &mut program);
    let (_neighbor, second) = one_window(&mut desk, &mut other);
    has(&mut desk, true);
    settles(&mut desk, &mut [&mut program, &mut other]);
    assert!(program.heard.offer.is_none());
    focus(&mut desk, Some(number), &mut [&mut program, &mut other]);
    assert_eq!(program.heard.kinds, [TEXT, "UTF8_STRING", "text/plain"]);
    assert!(other.heard.offer.is_none());
    // That there is something is all that was said.
    assert!(desk.pastes.is_empty());

    let offer = program.heard.offer.clone().unwrap();
    let from = program.pastes(&offer, TEXT);
    let again = program.pastes(&offer, "text/plain");
    desk.until("it is asked for", |desk| !desk.pastes.is_empty());
    let text = "Bom dia ☀ ".repeat(200_000);
    let expected = text.clone();
    let read = std::thread::spawn(move || (all_of(from), all_of(again)));
    // Once for both.
    let asked = desk.pastes.clone();
    assert_eq!(asked.len(), 1);
    desk.paste(asked[0], text.as_bytes());
    while !read.is_finished() {
        desk.listen(Duration::from_millis(20));
    }
    let (one, two) = read.join().unwrap();
    assert!(one == expected && two == expected);

    // Once the focus is gone, the offer is worth nothing, also when it is back.
    focus(&mut desk, Some(second), &mut [&mut program, &mut other]);
    assert_eq!(all_of(program.pastes(&offer, TEXT)), "");
    focus(&mut desk, Some(number), &mut [&mut program, &mut other]);
    assert_eq!(all_of(program.pastes(&offer, TEXT)), "");
    assert_eq!(desk.pastes, asked);
    let offer = program.heard.offer.clone().unwrap();
    let from = program.pastes(&offer, TEXT);
    desk.until("it is asked for", |desk| desk.pastes.len() == 2);
    // The Mac says no.
    let asked = desk.pastes[1];
    desk.paste(asked, b"");
    assert_eq!(all_of(from), "");

    // Nobody has the focus.
    let offer = program.heard.offer.clone().unwrap();
    focus(&mut desk, None, &mut [&mut program, &mut other]);
    assert_eq!(all_of(program.pastes(&offer, TEXT)), "");
    assert_eq!((desk.pastes.len(), desk.not_pasted), (2, 0));
    focus(&mut desk, Some(number), &mut [&mut program, &mut other]);
    let offer = program.heard.offer.clone().unwrap();

    // A picture is in it now.
    has(&mut desk, false);
    settles(&mut desk, &mut [&mut program, &mut other]);
    assert!(program.heard.offer.is_none());
    assert_eq!(all_of(program.pastes(&offer, TEXT)), "");
}

#[test]
fn a_program_that_pastes_and_goes_gets_the_text() {
    let mut desk = Desk::new(1, LINGER);
    let mut program = Program::new(&desk.display());
    let (window, number) = one_window(&mut desk, &mut program);
    has(&mut desk, true);
    focus(&mut desk, Some(number), &mut [&mut program]);
    // In one breath, as command lines do: it needs the window only to have the focus.
    let offer = program.heard.offer.clone().unwrap();
    let from = program.pastes(&offer, TEXT);
    window.toplevel.destroy();
    window.shell.destroy();
    window.surface.destroy();
    program.talk();
    // Now it has no window, and gets nothing more, though the Mac has not said so yet.
    let late = program.pastes(&offer, TEXT);
    program.talk();
    desk.until("the window is gone", |desk| desk.windows[&number].gone);
    assert_eq!((desk.pastes.len(), desk.not_pasted), (1, 0));
    let asked = desk.pastes[0];
    desk.paste(asked, "Olá".as_bytes());
    assert_eq!(all_of(from), "Olá");
    assert_eq!(all_of(late), "");
}

#[test]
fn programs_paste_from_each_other_until_the_mac_has_something_else() {
    let mut desk = Desk::new(1, LINGER);
    let mut program = Program::new(&desk.display());
    let mut other = Program::new(&desk.display());
    let (_window, number) = one_window(&mut desk, &mut program);
    let (_neighbor, second) = one_window(&mut desk, &mut other);
    focus(&mut desk, Some(number), &mut [&mut program, &mut other]);
    program.copies(&[TEXT, "text/html"], Some(b"mine"));
    program.talk();
    program.talk();
    desk.until("the Mac has it", |desk| desk.copied == ["mine"]);
    focus(&mut desk, Some(second), &mut [&mut program, &mut other]);
    let offer = other.heard.offer.clone().unwrap();
    // All kinds of it.
    let from = other.pastes(&offer, "text/html");
    settles(&mut desk, &mut [&mut other, &mut program]);
    assert_eq!(all_of(from), "mine");
    assert_eq!(program.heard.lost_clipboard, 0);
    has(&mut desk, true);
    settles(&mut desk, &mut [&mut program, &mut other]);
    assert_eq!(program.heard.lost_clipboard, 1);
    assert_eq!(other.heard.kinds.len(), 3);
}

#[test]
fn what_was_copied_outlives_its_program() {
    let mut desk = Desk::new(1, LINGER);
    let mut program = Program::new(&desk.display());
    let mut other = Program::new(&desk.display());
    let (_window, number) = one_window(&mut desk, &mut program);
    let (_neighbor, second) = one_window(&mut desk, &mut other);
    focus(&mut desk, Some(number), &mut [&mut program, &mut other]);
    program.copies(&[TEXT], Some(b"mine"));
    program.talk();
    program.talk();
    desk.until("the Mac has it", |desk| desk.copied == ["mine"]);
    drop(program);
    desk.until("it has ended", |desk| desk.shown() == [second]);
    focus(&mut desk, Some(second), &mut [&mut other]);
    let offer = other.heard.offer.clone().unwrap();
    let from = other.pastes(&offer, TEXT);
    desk.until("the Mac is asked", |desk| desk.pastes.len() == 1);
    let asked = desk.pastes[0];
    desk.paste(asked, b"mine");
    assert_eq!(all_of(from), "mine");
}

#[test]
fn whoever_pastes_and_does_not_read_keeps_nobody() {
    let mut desk = Desk::new(1, LINGER);
    let mut program = Program::new(&desk.display());
    let (_window, number) = one_window(&mut desk, &mut program);
    has(&mut desk, true);
    focus(&mut desk, Some(number), &mut [&mut program]);
    let offer = program.heard.offer.clone().unwrap();
    let mut idle: Vec<_> = (0..30).map(|_| program.pastes(&offer, TEXT)).collect();
    // Neither a file nor anything else that it may have to wait for.
    let folder = tempfile::tempdir().unwrap();
    let file = std::fs::File::create(folder.path().join("file")).unwrap();
    offer.receive(TEXT.to_owned(), file.as_fd());
    settles(&mut desk, &mut [&mut program]);
    assert_eq!(desk.pastes.len(), 1);
    let asked = desk.pastes[0];
    desk.paste(asked, &vec![b'a'; 1 << 20]);
    settles(&mut desk, &mut [&mut program]);
    // It has 8 at once, and the others were told at once that there is nothing.
    let mut byte = [0];
    let got = idle.iter_mut().map(|from| from.read(&mut byte).unwrap());
    assert_eq!(got.sum::<usize>(), 8);
    let worked = desk.worked();
    desk.until_quiet(Duration::from_millis(500));
    assert!(desk.worked() - worked < Duration::from_millis(100));
    assert_eq!(file.metadata().unwrap().len(), 0);
    // Later there is room again.
    std::thread::sleep(Duration::from_secs(11));
    program.talk();
    let mut from = program.pastes(&offer, TEXT);
    desk.until("it is asked for anew", |desk| desk.pastes.len() == 2);
    let asked = desk.pastes[1];
    desk.paste(asked, b"b");
    assert_eq!(from.read(&mut byte).unwrap(), 1);
    // One text that never ends is too much.
    let _from = program.pastes(&offer, TEXT);
    program.talk();
}
