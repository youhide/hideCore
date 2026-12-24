//! The list as the mouse and the keyboard find it, with the networks as its kind.

use std::sync::Arc;

use gpui::{Modifiers, TestAppContext, VisualTestContext, WindowAppearance, size};
use hidecore_client::model::{Container, ContainerState, Network};
use hidecore_client::unused::Unused;
use hidecore_core::model::EngineState;

use super::*;
use crate::networks::Networks;

const WINDOW: (f32, f32) = (700., 500.);

fn network(name: &str) -> Network {
    Network {
        id: format!("{name}-id"),
        name: name.into(),
        driver: "bridge".into(),
        subnets: Vec::new(),
        internal: false,
        labels: Default::default(),
    }
}

fn container(name: &str, networks: &[&str]) -> Container {
    Container {
        id: format!("{name}-id"),
        name: name.into(),
        image: "nginx".into(),
        image_id: String::new(),
        state: ContainerState::Running,
        health: None,
        exit_code: None,
        created: 0,
        ports: Vec::new(),
        volumes: Vec::new(),
        networks: networks.iter().map(|name| (*name).to_owned()).collect(),
        labels: Default::default(),
    }
}

fn snapshot(networks: &[&str]) -> Snapshot {
    let networks: Vec<_> = networks.iter().map(|name| network(name)).collect();
    let containers = [container("web", &["one"]), container("db", &["bridge"])];
    Snapshot {
        engine: Some(EngineState::Running),
        loaded: true,
        networks: Arc::new(networks),
        containers: Arc::new(containers.into()),
        ..Snapshot::default()
    }
}

#[gpui::test]
fn it_says_that_there_are_more(cx: &mut TestAppContext) {
    let mut now = snapshot(&["one", "two"]);
    let mut said = |now: &Snapshot| {
        let store = cx.new(|cx| Store::for_a_test(now.clone(), cx));
        let list = cx.new(|cx| List::<Networks>::new(store, cx));
        list.read_with(cx, |list, cx| list.counted(cx))
    };
    assert_eq!(said(&now), "2 networks");
    now.all.networks = Some(25_310);
    assert_eq!(
        said(&now),
        "2 networks. Only the first 10000 of 25310 are listed"
    );
}

/// The window of an app that came at login opens long after the first news.
#[gpui::test]
fn it_begins_with_what_is_known_already(cx: &mut TestAppContext) {
    let store = cx.new(|cx| Store::for_a_test(snapshot(&["bridge", "one"]), cx));
    let list = cx.new(|cx| List::<Networks>::new(store, cx));
    assert_eq!(list.read_with(cx, |list, _| list.shown.len()), 2);
}

/// `bridge`, `one`, `three` and `two`, in this order, with `web` in `one`.
fn show(cx: &mut TestAppContext) -> (Entity<List<Networks>>, &mut VisualTestContext) {
    show_these(&["bridge", "one", "three", "two"], cx)
}

fn show_these<'a>(
    networks: &[&str],
    cx: &'a mut TestAppContext,
) -> (Entity<List<Networks>>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        cx.set_global(Colors::of(WindowAppearance::Dark));
        crate::menu::bind_keys(cx);
        bind_keys(cx);
    });
    let store = cx.new(|cx| Store::for_a_test(snapshot(networks), cx));
    let (window, cx) = cx.add_window_view(|window, cx| {
        shown::set(window, cx);
        let list = cx.new(|cx| {
            let mut list = List::new(store, cx);
            list.set_on_screen(true, cx);
            list
        });
        Shown(list)
    });
    let list = window.read_with(cx, |window, _| window.0.clone());
    cx.simulate_resize(size(px(WINDOW.0), px(WINDOW.1)));
    (list, cx)
}

/// The list with what is beside it, as the window has them.
struct Shown(Entity<List<Networks>>);

impl Render for Shown {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (list, beside) = self.0.views(cx);
        div()
            .size_full()
            .flex()
            .child(div().flex_1().min_w_0().h_full().child(list))
            .children(beside.map(|beside| div().w(px(320.)).h_full().child(beside)))
    }
}

/// The middle of a row, counted from 0.
fn row(index: usize) -> Point<Pixels> {
    point(px(60.), px(31. + (index as f32 + 0.5) * table::ROW_HEIGHT))
}

fn press(at: Point<Pixels>, button: MouseButton, cx: &mut VisualTestContext) {
    cx.simulate_mouse_down(at, button, Modifiers::default());
    cx.simulate_mouse_up(at, button, Modifiers::default());
    cx.run_until_parked();
}

/// Chooses a line of the menu with the mouse.
fn choose(line: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(line).expect("it is in the menu");
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::default());
    press(bounds.center(), MouseButton::Left, cx);
}

fn copied(cx: &mut VisualTestContext) -> Option<String> {
    cx.read_from_clipboard().and_then(|item| item.text())
}

fn is_open(list: &Entity<List<Networks>>, cx: &VisualTestContext) -> bool {
    list.read_with(cx, |list, _| list.menu.is_some())
}

#[gpui::test]
fn the_right_button_opens_the_menu_of_what_is_under_it(cx: &mut TestAppContext) {
    let (list, cx) = show(cx);
    press(row(2), MouseButton::Right, cx);
    let of = list.read_with(cx, |list, _| {
        list.menu.as_ref().map(|menu| menu.of.join(" "))
    });
    assert_eq!(of.as_deref(), Some("three-id"));
    // It is about that row, and chooses none.
    assert!(list.read_with(cx, |list, _| list.chosen.ids().is_empty()));
    let copy = cx.debug_bounds("menu: Copy ID").expect("the copies");
    let delete = cx.debug_bounds("menu: Delete…").expect("the verbs");
    // What loses something is not where the keyboard begins.
    assert!(copy.top() < delete.top());
    choose("menu: Copy Name", cx);
    assert_eq!(copied(cx).as_deref(), Some("three"));
    assert!(!is_open(&list, cx));

    // A press beside it closes it, and one on another row opens that one's.
    press(row(2), MouseButton::Right, cx);
    press(row(3), MouseButton::Right, cx);
    choose("menu: Copy ID", cx);
    assert_eq!(copied(cx).as_deref(), Some("two-id"));
    press(row(2), MouseButton::Right, cx);
    press(point(px(600.), px(480.)), MouseButton::Left, cx);
    assert!(!is_open(&list, cx));
}

#[gpui::test]
fn the_keyboard_does_what_the_mouse_does(cx: &mut TestAppContext) {
    let (list, cx) = show(cx);
    press(row(0), MouseButton::Left, cx);
    cx.simulate_keystrokes("down down secondary-c");
    assert_eq!(copied(cx).as_deref(), Some("three"));
    for keys in ["shift-f10", "menu"] {
        cx.simulate_keystrokes(keys);
        assert!(is_open(&list, cx), "{keys}");
        cx.simulate_keystrokes("end up enter");
        assert_eq!(copied(cx).as_deref(), Some("three-id"));
        // The arrows are the list's again.
        assert!(!is_open(&list, cx));
        cx.simulate_keystrokes("up down");
    }
    cx.simulate_keystrokes("menu escape down");
    let selected = list.read_with(cx, |list, _| list.chosen.one().cloned());
    assert_eq!(selected.as_deref(), Some("two-id"));

    // Deleting asks first, from the menu as from the key.
    for keys in ["menu end enter", "delete"] {
        cx.simulate_keystrokes(keys);
        let (question, _) = cx.pending_prompt().expect(keys);
        assert_eq!(question, "Delete the network two?");
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
    }
    cx.simulate_keystrokes("delete");
    cx.simulate_prompt_answer("Delete");
    cx.run_until_parked();
    // There is no engine here to do it.
    let problem = list.read_with(cx, |list, _| list.problem.clone().unwrap_or_default());
    assert!(problem.starts_with("Could not delete two: "), "{problem}");
}

#[gpui::test]
fn what_is_off_says_why_and_does_nothing(cx: &mut TestAppContext) {
    let (list, cx) = show(cx);
    press(row(0), MouseButton::Right, cx);
    choose("menu: Delete…", cx);
    assert!(is_open(&list, cx) && !cx.has_pending_prompt());
    // The keys go past it.
    cx.simulate_keystrokes("down right");
    assert!(
        cx.debug_bounds("menu: web").is_some(),
        "it is in another network"
    );
    cx.simulate_keystrokes("left escape");
    assert!(!is_open(&list, cx));

    // While something is done to it, nothing else can be asked.
    let store = list.read_with(cx, |list, _| list.store.clone());
    store.update(cx, |store, _| {
        store.begin_for_a_test(Networks::NAME, "two-id", "Deleting")
    });
    press(row(3), MouseButton::Right, cx);
    choose("menu: Delete…", cx);
    assert!(is_open(&list, cx) && !cx.has_pending_prompt());
}

#[gpui::test]
fn it_stays_inside_the_window(cx: &mut TestAppContext) {
    let (list, cx) = show(cx);
    let inside = |cx: &mut VisualTestContext, name: &'static str| {
        let bounds = cx.debug_bounds(name).expect(name);
        assert!(
            bounds.left() >= px(0.) && bounds.right() <= px(WINDOW.0),
            "{bounds:?}"
        );
        assert!(
            bounds.top() >= px(0.) && bounds.bottom() <= px(WINDOW.1),
            "{bounds:?}"
        );
        bounds
    };
    press(point(px(600.), row(1).y), MouseButton::Right, cx);
    let menu = inside(cx, "menu");
    let connect = cx.debug_bounds("menu: Connect").expect("a menu of its own");
    cx.simulate_mouse_move(connect.center(), None, Modifiers::default());
    // On the other side, where there is room, and not over the first one.
    let beside = inside(cx, "menu: db");
    assert!(
        beside.right() <= menu.left() + px(8.),
        "{beside:?} {menu:?}"
    );
    // Going there with the pointer keeps it open.
    choose("menu: db", cx);
    assert!(!is_open(&list, cx));
    let problem = list.read_with(cx, |list, _| list.problem.clone().unwrap_or_default());
    assert!(
        problem.starts_with("Could not connect db to one: "),
        "{problem}"
    );

    // Without the bar that says so, the rows are where they were.
    list.update(cx, |list, cx| {
        list.problem = None;
        cx.notify();
    });
    cx.simulate_resize(size(px(700.), px(160.)));
    press(row(1), MouseButton::Right, cx);
    let bounds = cx.debug_bounds("menu").expect("it is open");
    assert!(
        bounds.top() >= px(0.) && bounds.bottom() <= px(160.),
        "{bounds:?}"
    );
    cx.simulate_keystrokes("end up enter");
    assert_eq!(copied(cx).as_deref(), Some("one-id"));
}

#[gpui::test]
fn an_empty_page_makes_the_first_one(cx: &mut TestAppContext) {
    let (list, cx) = show_these(&[], cx);
    let button = cx
        .debug_bounds("make-first")
        .expect("the button in the middle");
    press(button.center(), MouseButton::Left, cx);
    let form = |cx: &VisualTestContext| {
        list.read_with(cx, |list, _| {
            list.form.as_ref().map(|(form, _)| form.clone())
        })
    };
    let making = form(cx).expect("the form");
    // The keyboard is in its first field, and Enter goes on.
    cx.simulate_input("shared");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let problem = making.read_with(cx, |form, _| form.problem().unwrap_or_default());
    assert!(problem.starts_with("Could not create it: "), "{problem}");
    assert_eq!(form(cx), Some(making.clone()), "what was typed stays");

    // Made, it opens as soon as Docker tells of it, and not before.
    making.update(cx, |_, cx| cx.emit(FormEvent::Made("shared-id".into())));
    cx.run_until_parked();
    let selected =
        |cx: &VisualTestContext| list.read_with(cx, |list, _| list.chosen.one().cloned());
    assert!(form(cx).is_none() && selected(cx).is_none());
    let store = list.read_with(cx, |list, _| list.store.clone());
    store.update(cx, |store, cx| {
        store.hear_for_a_test(snapshot(&["shared"]), cx)
    });
    cx.run_until_parked();
    assert_eq!(selected(cx).as_deref(), Some("shared-id"));
}

#[gpui::test]
fn a_form_gives_way_to_an_item_and_comes_back(cx: &mut TestAppContext) {
    let (list, cx) = show(cx);
    let make = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| list.update(cx, |list, cx| list.make(window, cx)))
    };
    let form = make(cx);
    cx.simulate_input("half a na");
    press(row(1), MouseButton::Left, cx);
    assert!(list.read_with(cx, |list, _| matches!(
        list.beside,
        Some(Beside::Item { .. })
    )));
    assert_eq!(make(cx), form);
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    assert!(list.read_with(cx, |list, _| list.form.is_none() && list.beside.is_none()));
    // The arrows are the list's.
    cx.simulate_keystrokes("down");
    assert!(list.read_with(cx, |list, _| list.chosen.one().is_some()));
}

#[gpui::test]
fn what_nothing_uses_is_shown_before_it_goes(cx: &mut TestAppContext) {
    let (list, cx) = show(cx);
    cx.executor().allow_parking();
    let button = |cx: &mut VisualTestContext, name: &'static str| {
        let bounds = cx.debug_bounds(name).expect(name);
        press(bounds.center(), MouseButton::Left, cx);
    };
    button(cx, "unused");
    let pane = list.read_with(cx, |list, _| match &list.beside {
        Some(Beside::Unused { pane, .. }) => pane.clone(),
        _ => panic!("it is beside the list"),
    });
    let one = |name: &str, precious| Unused {
        id: format!("{name}-id"),
        name: name.into(),
        precious,
        ..Unused::default()
    };
    pane.update(cx, |pane, cx| {
        pane.show_for_a_test(vec![one("three", false), one("two", true)], cx);
    });
    cx.run_until_parked();

    // What has data under a name goes only if it was chosen, and is asked for again.
    button(cx, "unused: two");
    button(cx, "delete-unused");
    let (question, lost) = cx.pending_prompt().expect("a question");
    assert_eq!(question, "Delete 2 networks with their data?");
    assert!(lost.starts_with("two. "), "{lost}");
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert!(list.read_with(cx, |list, _| matches!(
        list.beside,
        Some(Beside::Unused { .. })
    )));

    // The rest goes at once: this was the question.
    button(cx, "unused: two");
    button(cx, "delete-unused");
    let work = list.read_with(cx, |list, _| match &list.beside {
        Some(Beside::Work { work, .. }) => work.clone(),
        _ => panic!("how it goes is in its place"),
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !work.read_with(cx, |work, _| work.is_over()) {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
    }
    // There is no engine here. In sight it needs no line; out of sight it has one, until
    // it was read.
    let lines = |cx: &VisualTestContext| {
        list.read_with(cx, |list, cx| {
            let lines = list.lines(cx).into_iter();
            lines.map(|line| (line.text, line.tone)).collect::<Vec<_>>()
        })
    };
    assert!(lines(cx).is_empty());
    press(row(1), MouseButton::Left, cx);
    let away = lines(cx);
    assert!(
        away[0]
            .0
            .starts_with("Could not delete all that was chosen: "),
        "{away:?}"
    );
    assert_eq!(away[0].1, Tone::Failed);
    work.update(cx, |work, cx| work.dismiss(cx));
    cx.run_until_parked();
    assert!(lines(cx).is_empty());
}

#[test]
fn many_names_are_not_all_said() {
    assert_eq!(count("networks", 1), "1 network");
    assert_eq!(count("images", 12), "12 images");
    assert_eq!(names(&["a", "b"]), "a, b");
    let all = ["a"; 10];
    assert_eq!(names(&all), "a, a, a, a, a, a, a, a and 2 more");
}

fn chosen(list: &Entity<List<Networks>>, cx: &VisualTestContext) -> Vec<String> {
    list.read_with(cx, |list, _| {
        let mut ids = list.chosen.ids().to_vec();
        ids.sort();
        ids
    })
}

#[gpui::test]
fn several_are_chosen_with_the_mouse(cx: &mut TestAppContext) {
    let (list, cx) = show(cx);
    let more = cx.update(|_, cx| Modifiers::secondary_key(cx));
    let up_close = |cx: &VisualTestContext| list.read_with(cx, |list, _| list.open.clone());
    cx.simulate_click(row(1), Modifiers::default());
    assert_eq!(up_close(cx).as_deref(), Some("one-id"));
    cx.simulate_click(row(3), more);
    assert_eq!(chosen(&list, cx), ["one-id", "two-id"]);
    assert_eq!(up_close(cx), None, "none of several is up close");
    cx.simulate_click(row(1), more);
    assert_eq!(up_close(cx).as_deref(), Some("two-id"));
    cx.simulate_click(row(0), Modifiers::shift());
    assert_eq!(
        chosen(&list, cx).len(),
        2,
        "from the last one pressed with the other key"
    );

    cx.simulate_click(row(1), Modifiers::default());
    cx.simulate_click(row(3), Modifiers::shift());
    assert_eq!(chosen(&list, cx), ["one-id", "three-id", "two-id"]);
    // The menu of one of them is that of all, and that of another only its own.
    press(row(2), MouseButton::Right, cx);
    choose("menu: Copy Names", cx);
    assert_eq!(copied(cx).as_deref(), Some("one\nthree\ntwo"));
    press(row(0), MouseButton::Right, cx);
    choose("menu: Copy Name", cx);
    assert_eq!(copied(cx).as_deref(), Some("bridge"));
    assert_eq!(chosen(&list, cx).len(), 3);

    // One question for all, with their names.
    let delete = cx.debug_bounds("several: Delete").expect("their button");
    press(delete.center(), MouseButton::Left, cx);
    let (question, lost) = cx.pending_prompt().expect("a question");
    assert_eq!(question, "Delete 3 networks?");
    assert!(lost.starts_with("one, three, two. "), "{lost}");
    cx.simulate_prompt_answer("Delete");
    cx.run_until_parked();
    let problem = list.read_with(cx, |list, _| list.problem.clone().unwrap_or_default());
    assert_eq!(problem.lines().count(), 3, "{problem}");
}

#[gpui::test]
fn several_are_chosen_with_the_keyboard(cx: &mut TestAppContext) {
    let (list, cx) = show(cx);
    press(row(0), MouseButton::Left, cx);
    cx.simulate_keystrokes("shift-down shift-down");
    assert_eq!(chosen(&list, cx), ["bridge-id", "one-id", "three-id"]);
    cx.simulate_keystrokes("shift-up secondary-c");
    assert_eq!(copied(cx).as_deref(), Some("bridge\none"));

    // Docker's own is no part of what goes.
    cx.simulate_keystrokes("secondary-a");
    assert_eq!(chosen(&list, cx).len(), 4);
    // In the menu it is the last.
    for keys in ["delete", "menu up enter"] {
        cx.simulate_keystrokes(keys);
        let (question, _) = cx.pending_prompt().expect(keys);
        assert_eq!(question, "Delete 3 networks?");
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
    }

    // What the search hides is chosen no longer.
    list.update(cx, |list, cx| list.set_filter("t", cx));
    cx.run_until_parked();
    assert_eq!(chosen(&list, cx), ["three-id", "two-id"]);
    cx.simulate_keystrokes("escape");
    assert!(chosen(&list, cx).is_empty());
    cx.simulate_keystrokes("down");
    assert_eq!(chosen(&list, cx), ["three-id"]);
}

#[gpui::test]
fn beside_the_rows_the_menu_is_the_page_s(cx: &mut TestAppContext) {
    let (list, cx) = show(cx);
    let below = point(px(60.), px(400.));
    press(below, MouseButton::Right, cx);
    choose("menu: Select All", cx);
    assert_eq!(chosen(&list, cx).len(), 4);
    press(below, MouseButton::Right, cx);
    choose("menu: New Network", cx);
    assert!(list.read_with(cx, |list, _| matches!(list.beside, Some(Beside::Form))));
    // Its first field has the keyboard, and not the list, which had it before the menu.
    cx.simulate_input("abc");
    cx.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(chosen(&list, cx).len(), 0);
}

/// The labels of what the open menu offers.
#[gpui::test]
fn what_is_done_on_another_computer_names_it(cx: &mut TestAppContext) {
    use hidecore_client::live::Far;
    use hidecore_client::remote::State;

    use crate::containers::Containers;
    use crate::trial;

    let mut now = snapshot(&["one"]);
    let far = |connection, seen| Far {
        name: "nas".into(),
        connection,
        seen,
    };
    now.far = Some(far(State::Connected, None));
    let (trial, cx) = trial::open::<Containers>(now.clone(), cx);
    let (list, store) = trial.read_with(cx, |trial, _| (trial.list.clone(), trial.store.clone()));
    let labels = trial::menu_of(&list, "web-id", cx);
    for there in ["Stop", "Rename…", "Logs", "Show Image", "Delete on nas…"] {
        assert!(
            labels.iter().any(|label| label == there),
            "{there}: {labels:?}"
        );
    }
    // Nothing of this computer is offered for it.
    for here in ["Browser", "Folder", "Files", "Make Again"] {
        assert!(
            !labels.iter().any(|label| label.contains(here)),
            "{here}: {labels:?}"
        );
    }

    let of_page = |cx: &mut VisualTestContext| {
        list.update_in(cx, |list, window, cx| {
            list.menu_for_a_test(Vec::new(), window, cx)
        })
    };
    let labels = of_page(cx);
    assert!(
        labels.iter().any(|label| label == "Delete Unused on nas…"),
        "{labels:?}"
    );

    // The question says where, and so does its button.
    trial::press(trial::row(0), MouseButton::Left, cx);
    cx.simulate_keystrokes("delete");
    let (question, _) = cx.pending_prompt().expect("a question");
    assert!(question.ends_with(" on nas?"), "{question}");
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    cx.simulate_keystrokes("delete");
    cx.simulate_prompt_answer("Delete on nas");
    cx.run_until_parked();

    // What was there stays in the list when the connection is lost, to be looked at.
    now.engine = None;
    now.far = Some(far(State::Away("no route".into()), Some(1)));
    store.update(cx, |store, cx| store.hear_for_a_test(now, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("lost").is_some());
    assert_eq!(list.read_with(cx, |list, _| list.shown.len()), 2);
    let labels = trial::menu_of(&list, "web-id", cx);
    assert_eq!(labels, ["Logs", "Show Image", "Copy Name", "Copy ID"]);
    cx.simulate_keystrokes("delete");
    assert!(!cx.has_pending_prompt());
    assert_eq!(of_page(cx), ["Select All"]);
    assert!(!list.read_with(cx, |list, cx| list.can_make(cx)));
}

#[test]
fn a_question_names_the_computer_before_its_end() {
    let mut cx = gpui::TestAppContext::single();
    let mut now = snapshot(&[]);
    let here = cx.new(|cx| Store::for_a_test(now.clone(), cx));
    now.far = Some(hidecore_client::live::Far {
        name: "nas".into(),
        connection: hidecore_client::remote::State::Connected,
        seen: None,
    });
    let nas = cx.new(|cx| Store::for_a_test(now, cx));
    for (text, there) in [
        ("Delete web-1?", "Delete web-1 on nas?"),
        ("Delete Unused…", "Delete Unused on nas…"),
        ("Delete", "Delete on nas"),
    ] {
        assert_eq!(here.read_with(&cx, |store, _| store.on_it(text)), text);
        assert_eq!(nas.read_with(&cx, |store, _| store.on_it(text)), there);
    }
}
