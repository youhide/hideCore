//! The form as the menu, the mouse and the keyboard find it, on the page of the volumes.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyView, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext,
    WindowAppearance, point, size,
};
use hidecore_client::model::{Container, ContainerState, Volume};
use hidecore_core::model::EngineState;

use super::*;
use crate::form::AnyForm;
use crate::list::{self, List, Page};
use crate::pane::FactsPane;
use crate::table;

fn volume(name: &str, is_elsewhere: bool) -> Volume {
    Volume {
        name: name.into(),
        driver: "local".into(),
        created: String::new(),
        labels: Default::default(),
        is_elsewhere,
    }
}

fn container(name: &str, state: ContainerState, volume: &str) -> Container {
    Container {
        id: format!("{name}-id"),
        name: name.into(),
        image: "postgres".into(),
        image_id: String::new(),
        state,
        health: None,
        exit_code: None,
        created: 0,
        ports: Vec::new(),
        volumes: vec![volume.into()],
        networks: Vec::new(),
        labels: Default::default(),
    }
}

/// `data`, whose files are on another computer and which `db` writes to, and `old`, whose container is stopped.
fn snapshot() -> Snapshot {
    Snapshot {
        engine: Some(EngineState::Running),
        loaded: true,
        volumes: Arc::new(vec![volume("data", true), volume("old", false)]),
        containers: Arc::new(vec![
            container("db", ContainerState::Running, "data"),
            container("gone", ContainerState::Exited, "old"),
        ]),
        ..Snapshot::default()
    }
}

struct Shown {
    list: Entity<List<Volumes>>,
    store: Entity<Store>,
}

impl Render for Shown {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (list, beside): (AnyView, _) = self.list.views(cx);
        div()
            .size_full()
            .flex()
            .child(div().flex_1().min_w_0().h_full().child(list))
            .children(beside.map(|beside| div().w(px(360.)).h_full().child(beside)))
    }
}

fn show(cx: &mut TestAppContext) -> (Entity<Shown>, &mut VisualTestContext) {
    cx.update(|cx| {
        cx.set_global(Colors::of(WindowAppearance::Dark));
        crate::menu::bind_keys(cx);
        list::bind_keys(cx);
        crate::text_field::bind_keys(cx);
    });
    // Work is on a thread of its own.
    cx.executor().allow_parking();
    let store = cx.new(|cx| Store::for_a_test(snapshot(), cx));
    let (shown, cx) = cx.add_window_view(|window, cx| {
        shown::set(window, cx);
        let list = cx.new(|cx| List::new(store.clone(), cx));
        list.set_on_screen(true, cx);
        list.set_filter("", cx);
        Shown { list, store }
    });
    cx.simulate_resize(size(px(800.), px(600.)));
    (shown, cx)
}

fn press(at: Point<Pixels>, button: MouseButton, cx: &mut VisualTestContext) {
    cx.simulate_mouse_down(at, button, Modifiers::default());
    cx.simulate_mouse_up(at, button, Modifiers::default());
    cx.run_until_parked();
}

fn press_on(what: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(what).expect(what);
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::default());
    press(bounds.center(), MouseButton::Left, cx);
}

/// Opens the menu of a row, counted from 0, and chooses a line of it.
fn choose(index: usize, line: &'static str, cx: &mut VisualTestContext) {
    let row = point(px(60.), px(31. + (index as f32 + 0.5) * table::ROW_HEIGHT));
    press(row, MouseButton::Right, cx);
    press_on(line, cx);
}

/// The form that is open.
fn form(shown: &Entity<Shown>, cx: &mut VisualTestContext) -> Entity<NewVolume> {
    let pane = shown.read_with(cx, |shown, cx| shown.list.read(cx).pane(cx));
    // Of the + it is the form itself, and of a menu one that may be any.
    match pane.expect("it is open").downcast::<AnyForm>() {
        Ok(form) => form.read_with(cx, |form, _| form.form()).expect("of ours"),
        Err(form) => form.downcast().expect("a form"),
    }
}

fn problem(form: &Entity<NewVolume>, cx: &VisualTestContext) -> String {
    form.read_with(cx, |form, _| {
        form.problem.clone().unwrap_or_default().into()
    })
}

/// What the page's work says once it ended. There is no engine here to do any.
fn failed(shown: &Entity<Shown>, cx: &mut VisualTestContext) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        let line = shown.read_with(cx, |shown, cx| {
            let mut works = shown.store.read(cx).works(Volumes::NAME);
            works.next().and_then(|work| work.read(cx).line())
        });
        match line {
            Some((line, _)) if line.starts_with("Could not") => return line,
            _ => assert!(Instant::now() < deadline, "no work ended"),
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui::test]
fn a_volume_in_use_is_duplicated_as_the_user_chose(cx: &mut TestAppContext) {
    let (shown, cx) = show(cx);
    choose(0, "menu: Duplicate…", cx);
    let form = form(&shown, cx);
    let name = form.read_with(cx, |form, cx| form.name.read(cx).text().to_owned());
    assert_eq!(name, "data-copy");
    // Not before it is said what the database does meanwhile.
    press_on("go", cx);
    assert!(problem(&form, cx).starts_with("Choose what"));
    let begun = |cx: &mut VisualTestContext| {
        shown.read_with(cx, |shown, cx| {
            shown.store.read(cx).works(Volumes::NAME).count()
        })
    };
    assert_eq!(begun(cx), 0);
    cx.update(|window, cx| {
        form.update(cx, |form, cx| {
            form.care = Some(Care::Pause);
            form.focus(window, cx);
        });
    });

    // Never into one that is there.
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("old");
    cx.simulate_keystrokes("enter");
    assert_eq!(problem(&form, cx), "There is a volume named old already.");
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("a b");
    cx.simulate_keystrokes("enter");
    assert!(problem(&form, cx).starts_with("Docker does not take it"));
    assert_eq!(begun(cx), 0);
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("other");
    cx.simulate_keystrokes("enter");
    assert_eq!(problem(&form, cx), "");
    assert_eq!(begun(cx), 1);
    assert!(failed(&shown, cx).starts_with("Could not duplicate data: "));
}

#[gpui::test]
fn a_volume_that_nothing_writes_to_needs_no_choice(cx: &mut TestAppContext) {
    let (shown, cx) = show(cx);
    choose(1, "menu: Export to a File…", cx);
    let form = form(&shown, cx);
    press_on("go", cx);
    assert!(cx.did_prompt_for_new_path());
    // A container that starts while the system asks is not passed over.
    let mut now = snapshot();
    now.containers = Arc::new(vec![container("gone", ContainerState::Running, "old")]);
    let store = shown.read_with(cx, |shown, _| shown.store.clone());
    store.update(cx, |store, cx| store.hear_for_a_test(now, cx));
    cx.simulate_new_path_selection(|folder| Some(folder.join("old.tar")));
    cx.run_until_parked();
    assert!(problem(&form, cx).starts_with("Choose what"));

    store.update(cx, |store, cx| store.hear_for_a_test(snapshot(), cx));
    press_on("go", cx);
    cx.simulate_new_path_selection(|_| None);
    cx.run_until_parked();
    press_on("go", cx);
    cx.simulate_new_path_selection(|folder| Some(folder.join("old.tar")));
    assert!(failed(&shown, cx).starts_with("Could not export old: "));
}

#[gpui::test]
fn escape_closes_the_form_without_a_name_too(cx: &mut TestAppContext) {
    let (shown, cx) = show(cx);
    for line in ["menu: Duplicate…", "menu: Export to a File…"] {
        choose(1, line, cx);
        assert!(cx.debug_bounds("go").is_some(), "{line}");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        let pane = shown.read_with(cx, |shown, cx| shown.list.read(cx).pane(cx).is_some());
        assert!(!pane, "{line}");
    }
}

#[gpui::test]
fn a_file_becomes_a_new_volume(cx: &mut TestAppContext) {
    let (shown, cx) = show(cx);
    choose(0, "menu: New Volume from a File…", cx);
    cx.simulate_path_prompt_response(|_| Some(vec!["/home/me/shop.db.tar.gz".into()]));
    cx.run_until_parked();
    let form = form(&shown, cx);
    let name = form.read_with(cx, |form, cx| form.name.read(cx).text().to_owned());
    assert_eq!(name, "shop.db");
    press_on("go", cx);
    assert!(failed(&shown, cx).starts_with("Could not import shop.db: "));
}

#[gpui::test]
fn the_menu_opens_the_files(cx: &mut TestAppContext) {
    let (shown, cx) = show(cx);
    choose(1, "menu: Files", cx);
    let pane = shown.read_with(cx, |shown, cx| shown.list.read(cx).pane(cx));
    let pane = pane
        .expect("it is up close")
        .downcast::<FactsPane<Volumes>>();
    assert!(pane.unwrap().read_with(cx, |pane, _| pane.shows_files()));
}

#[gpui::test]
fn the_plus_keeps_what_was_typed(cx: &mut TestAppContext) {
    let (shown, cx) = show(cx);
    let plus = |cx: &mut VisualTestContext| {
        let list = shown.read_with(cx, |shown, _| shown.list.clone());
        cx.update(|window, cx| Page::make(&list, window, cx));
        cx.run_until_parked();
        let form = form(&shown, cx);
        form.read_with(cx, |form, cx| {
            (form.purpose.clone(), form.name.read(cx).text().to_owned())
        })
    };
    assert_eq!(plus(cx), (Purpose::New, String::new()));
    cx.simulate_input("fresh");
    // A form about an item is another one.
    choose(0, "menu: Duplicate…", cx);
    assert_eq!(plus(cx), (Purpose::New, "fresh".to_owned()));
}

#[test]
fn a_file_s_name_without_its_endings() {
    for (file, name) in [
        ("/a/data.tar", "data"),
        ("data.tar.gz", "data"),
        ("data.tgz", "data"),
        ("data", "data"),
    ] {
        assert_eq!(name_from(Path::new(file)), name);
    }
}
