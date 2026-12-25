//! Menus, as a program opens them and the Mac shows them.
#![cfg(target_os = "linux")]

mod program;
mod screen;

use std::time::Duration;

use hidecore_desktop::{Button, FromScreen, Pointer};
use program::{Menu, Own, Program};
use screen::Desk;
use wayland_client::Proxy;

const LINGER: Duration = Duration::from_secs(30);

/// A window of 400×300 points that has the focus, on a screen with 100 points to its left, 50 above it,
/// 200 to its right and 100 below.
fn one_window(desk: &mut Desk, program: &mut Program) -> (Own, u32) {
    let window = program.window("one");
    shows(program, &window.surface, 400, 300);
    let number = desk.wait_for_window();
    desk.focus(Some(number), &[]);
    desk.room(number, [-100, -50], [700, 450]);
    hears(desk, program);
    (window, number)
}

fn shows(
    program: &Program,
    surface: &wayland_client::protocol::wl_surface::WlSurface,
    width: i32,
    height: i32,
) {
    let pixels = [90, 60, 30, 255].repeat(usize::try_from(width * height).unwrap());
    program.draw(surface, (width, height), &pixels);
}

/// What was said on both sides is known on both.
fn hears(desk: &mut Desk, program: &mut Program) {
    desk.until_quiet(Duration::from_millis(60));
    program.talk();
    desk.until_quiet(Duration::from_millis(30));
}

/// Opens one, draws it, and says its number.
fn opened(
    desk: &mut Desk,
    program: &mut Program,
    on: &wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface,
    at: [i32; 2],
    size: [i32; 2],
    grabs: bool,
) -> (Menu, u32) {
    let before = desk.shown();
    let place = program.positioner(at, size);
    let menu = program.menu(on, &place, grabs);
    assert!(!program.is_done(&menu));
    let [.., width, height] = *program.heard.places.last().unwrap();
    shows(program, &menu.surface, width, height);
    desk.until("the menu", |desk| desk.shown().len() > before.len());
    let number = *desk.shown().last().unwrap();
    hears(desk, program);
    (menu, number)
}

fn button(desk: &mut Desk, window: u32, down: bool) {
    let button = Button::Left;
    desk.point(window, Pointer::Button { button, down });
}

fn click(desk: &mut Desk, window: u32, x: f64, y: f64) {
    desk.point(window, Pointer::At { x, y });
    button(desk, window, true);
    button(desk, window, false);
}

#[test]
fn a_menu_is_where_its_program_wants_it_and_on_the_screen() {
    let mut desk = Desk::new(1, LINGER);
    let mut program = Program::new(&desk.display());
    let (window, number) = one_window(&mut desk, &mut program);
    let (menu, first) = opened(
        &mut desk,
        &mut program,
        &window.shell,
        [20, 10],
        [150, 200],
        true,
    );
    let facts = desk.windows[&first].facts.clone().unwrap();
    assert!(facts.is_menu);
    assert_eq!(
        (facts.parent, facts.machine),
        (Some(number), Some("work".to_owned()))
    );
    assert_eq!(desk.place(first), (20, 10));
    assert_eq!(desk.windows[&first].canvas.size(), (150, 200));

    // One that is opened from it at its lower edge has no room below, nor to its right.
    let (second, other) = opened(
        &mut desk,
        &mut program,
        &menu.shell,
        [149, 190],
        [450, 220],
        true,
    );
    let facts = desk.windows[&other].facts.clone().unwrap();
    assert_eq!(facts.parent, Some(first));
    // From the window it is at 169, 200. To its left are 269 points, which is too little to be turned
    // over, so it is pushed. Above there are 249.
    assert_eq!(program.heard.places.last(), Some(&[130, -29, 450, 220]));
    assert_eq!(desk.place(other), (130, -29));

    // The window is moved to the right edge: only what asks for it is moved with it.
    desk.room(number, [-300, -50], [700, 450]);
    hears(&mut desk, &mut program);
    assert_eq!(desk.place(other), (130, -29));

    // The program wants it elsewhere.
    let place = program.positioner([0, 0], [100, 50]);
    place.set_reactive();
    second.popup.reposition(&place, 7);
    program.talk();
    assert_eq!(program.heard.places.last(), Some(&[0, 0, 100, 50]));
    for serial in program.heard.asked.drain(..) {
        second.shell.ack_configure(serial);
    }
    shows(&program, &second.surface, 100, 50);
    desk.until("it is there", |desk| desk.place(other) == (0, 0));
    assert_eq!(desk.windows[&other].canvas.size(), (100, 50));
    desk.room(number, [-400, -50], [450, 450]);
    hears(&mut desk, &mut program);
    // It would end at 120, and there are 50.
    assert_eq!(program.heard.places.last(), Some(&[-99, 0, 100, 50]));

    program.closes(&second);
    program.closes(&menu);
    program.connection.flush().unwrap();
    desk.until("both are gone", |desk| desk.shown() == [number]);
}

#[test]
fn keys_and_the_mouse_go_to_the_menu_that_was_opened_last() {
    let mut desk = Desk::new(1, LINGER);
    let mut program = Program::new(&desk.display());
    let (window, number) = one_window(&mut desk, &mut program);

    // The button that opens it stays down, is moved to an entry, and let go there.
    desk.point(number, Pointer::At { x: 25., y: 5. });
    button(&mut desk, number, true);
    hears(&mut desk, &mut program);
    let on = &window.shell;
    let (menu, first) = opened(&mut desk, &mut program, on, [20, 10], [150, 200], true);
    assert_eq!(program.heard.keys_at, Some(menu.surface.id()));
    desk.point(number, Pointer::At { x: 60., y: 50. });
    hears(&mut desk, &mut program);
    assert_eq!(program.heard.mouse_at, Some(menu.surface.id()));
    assert_eq!(program.heard.at, Some((40., 40.)));
    program.heard.buttons.clear();
    button(&mut desk, number, false);
    hears(&mut desk, &mut program);
    assert_eq!(program.heard.buttons.len(), 1);
    assert_eq!(program.heard.mouse_at, Some(menu.surface.id()));

    // One more, and the mouse is in it, by its own number.
    let (second, other) = opened(
        &mut desk,
        &mut program,
        &menu.shell,
        [149, 0],
        [100, 100],
        true,
    );
    desk.point(number, Pointer::Left);
    desk.point(other, Pointer::At { x: 5., y: 6. });
    desk.press(1);
    hears(&mut desk, &mut program);
    assert_eq!(program.heard.mouse_at, Some(second.surface.id()));
    assert_eq!(program.heard.at, Some((5., 6.)));
    assert_eq!(program.heard.keys_at, Some(second.surface.id()));
    assert_eq!(program.heard.keys, [(1, true), (1, false)]);

    // That was Escape. The program closes one, and the other one has the keys again.
    program.closes(&second);
    hears(&mut desk, &mut program);
    assert_eq!(program.heard.keys_at, Some(menu.surface.id()));
    assert_eq!(program.heard.mouse_at, None);
    program.closes(&menu);
    hears(&mut desk, &mut program);
    assert_eq!(program.heard.keys_at, Some(window.surface.id()));
    assert_eq!(desk.shown(), [number]);
    assert!(desk.windows[&first].gone);
}

#[test]
fn a_click_elsewhere_closes_all_menus() {
    let mut desk = Desk::new(1, LINGER);
    let mut program = Program::new(&desk.display());
    let (window, number) = one_window(&mut desk, &mut program);
    let mut other = Program::new(&desk.display());
    let neighbor = other.window("two");
    shows(&other, &neighbor.surface, 200, 100);
    desk.until("the other", |desk| desk.shown().len() == 2);
    let second = *desk.shown().last().unwrap();

    let two = |desk: &mut Desk, program: &mut Program| {
        let on = &window.shell;
        let (menu, _) = opened(desk, program, on, [0, 0], [100, 100], true);
        let (inner, _) = opened(desk, program, &menu.shell, [50, 0], [100, 100], true);
        assert_eq!(desk.shown().len(), 4);
        (menu, inner)
    };
    let are_closed = |desk: &mut Desk, program: &mut Program, (menu, inner): &(Menu, Menu)| {
        // Nobody waits for the program.
        desk.until("both are gone", |desk| desk.shown() == [number, second]);
        program.talk();
        assert!(program.is_done(menu) && program.is_done(inner));
        // The inner one first, as the program has to let go of them.
        let done = &program.heard.done;
        let place = |menu: &Menu| done.iter().position(|one| *one == menu.popup.id());
        assert!(place(inner) < place(menu));
        program.closes(inner);
        program.closes(menu);
        program.talk();
    };

    // In its own window the program sees to it.
    let menus = two(&mut desk, &mut program);
    program.heard.buttons.clear();
    click(&mut desk, number, 300., 250.);
    hears(&mut desk, &mut program);
    assert_eq!(program.heard.buttons.len(), 2);
    assert_eq!(desk.shown().len(), 4);
    // In another one's the click is heard there, too.
    desk.point(number, Pointer::Left);
    desk.point(second, Pointer::At { x: 10., y: 20. });
    other.talk();
    assert_eq!(other.heard.at, None);
    click(&mut desk, second, 10., 20.);
    are_closed(&mut desk, &mut program, &menus);
    other.talk();
    assert_eq!(
        (other.heard.at, other.heard.buttons.len()),
        (Some((10., 20.)), 2)
    );
    desk.point(second, Pointer::Left);

    // The focus goes, to another window or to none.
    let menus = two(&mut desk, &mut program);
    desk.focus(Some(number), &[]);
    hears(&mut desk, &mut program);
    assert_eq!(desk.shown().len(), 4);
    assert_eq!(program.heard.keys_at, Some(menus.1.surface.id()));
    desk.focus(None, &[]);
    are_closed(&mut desk, &mut program, &menus);
    assert_eq!(program.heard.keys_at, None);

    // The Mac says so.
    desk.focus(Some(number), &[]);
    hears(&mut desk, &mut program);
    let menus = two(&mut desk, &mut program);
    let first = desk.shown()[2];
    desk.say(&FromScreen::Close { window: first });
    are_closed(&mut desk, &mut program, &menus);

    // The Mac's program is another one.
    let menus = two(&mut desk, &mut program);
    desk.other_screen();
    are_closed(&mut desk, &mut program, &menus);
}

#[test]
fn a_program_that_nobody_is_at_gets_no_keys_for_its_menu() {
    let mut desk = Desk::new(1, LINGER);
    let mut program = Program::new(&desk.display());
    let (window, number) = one_window(&mut desk, &mut program);
    desk.focus(None, &[]);
    hears(&mut desk, &mut program);
    let place = program.positioner([0, 0], [10, 10]);
    let menu = program.menu(&window.shell, &place, true);
    assert!(program.is_done(&menu));
    // It draws it all the same, and nobody sees it.
    shows(&program, &menu.surface, 10, 10);
    hears(&mut desk, &mut program);
    assert_eq!(desk.shown(), [number]);

    // A hint wants no keys, and is shown. The window takes it along.
    let on = &window.shell;
    let (hint, _) = opened(&mut desk, &mut program, on, [5, 5], [50, 20], false);
    assert_eq!(program.heard.keys_at, None);
    window.surface.attach(None, 0, 0);
    window.surface.commit();
    program.talk();
    assert!(program.is_done(&hint));
    desk.until("nothing is left", |desk| desk.shown().is_empty());
}

#[test]
fn menus_have_limits_and_nonsense_hurts_nobody() {
    let mut desk = Desk::new(1, LINGER);
    let mut program = Program::new(&desk.display());
    let (window, number) = one_window(&mut desk, &mut program);
    let mut open: Vec<Menu> = Vec::new();
    for _ in 0..40 {
        let place = program.positioner([1, 1], [10, 10]);
        let on = open.last().map_or(&window.shell, |menu| &menu.shell);
        let on = on.clone();
        let menu = program.menu(&on, &place, true);
        if program.is_done(&menu) {
            program.closes(&menu);
            break;
        }
        shows(&program, &menu.surface, 10, 10);
        program.talk();
        open.push(menu);
    }
    assert_eq!(open.len(), 16);
    for menu in open.iter().rev() {
        program.closes(menu);
    }
    program.talk();
    // As far away as can be said, and as large.
    let most = i32::MAX;
    for (at, size) in [([most, most], [most, most]), ([most, 0], [1, 1])] {
        let place = program.positioner(at, size);
        place.set_offset(most, i32::MIN);
        let menu = program.menu(&window.shell, &place, false);
        shows(&program, &menu.surface, 10, 10);
        program.talk();
        program.closes(&menu);
    }
    desk.room(number, [i32::MIN, i32::MAX], [u32::MAX, 0]);
    let place = program.positioner([most, most], [most, most]);
    let menu = program.menu(&window.shell, &place, true);
    program.closes(&menu);
    program.talk();
    // All of them are windows, and count as such.
    let place = program.positioner([1, 1], [10, 10]);
    let mut refused = 0;
    for _ in 0..200 {
        let menu = program.menu(&window.shell, &place, false);
        refused += u32::from(program.is_done(&menu));
    }
    assert_eq!(refused, 200 - 127);
    // It is still there for others.
    let mut other = Program::new(&desk.display());
    let neighbor = other.window("two");
    shows(&other, &neighbor.surface, 20, 10);
    desk.until("the other", |desk| desk.shown().len() == 2);
}
