//! The projects' page: its menu, and its forms by the mouse and by the keyboard.

use std::fs;
use std::sync::Arc;

use gpui::{
    Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, WindowAppearance,
    point, px, size,
};
use hidecore_client::live::Snapshot;
use hidecore_client::model::{Container, ContainerState, Port, Volume};
use hidecore_core::model::EngineState;

use super::*;
use crate::list::{self, List, Page};
use crate::{menu, shown};

/// A folder with a Compose file, and the project `shop` that was started from it: `web`,
/// which publishes a port, and `db`, which does not run and has a volume.
fn shop(folder: &std::path::Path) -> Snapshot {
    fs::write(folder.join("compose.yaml"), "").unwrap();
    let label = |name: &str, value: String| (format!("com.docker.compose.{name}"), value);
    let file = folder.join("compose.yaml").display().to_string();
    let container = |service: &str, state: ContainerState| Container {
        id: format!("{service}-id"),
        name: format!("shop-{service}-1"),
        image: "nginx".into(),
        image_id: String::new(),
        state,
        health: None,
        exit_code: None,
        created: 0,
        ports: Vec::new(),
        volumes: Vec::new(),
        networks: Vec::new(),
        labels: [
            label("project", "shop".into()),
            label("service", service.into()),
            label("project.working_dir", folder.display().to_string()),
            label("project.config_files", file.clone()),
        ]
        .into(),
    };
    let mut web = container("web", ContainerState::Running);
    web.ports = vec![Port {
        container: 80,
        protocol: "tcp".into(),
        host: Some(8080),
    }];
    let mut db = container("db", ContainerState::Exited);
    db.volumes = vec!["shop_data".into()];
    let volume = |name: &str, project: &str| Volume {
        name: name.into(),
        driver: "local".into(),
        created: String::new(),
        labels: [label("project", project.into())].into(),
        is_elsewhere: false,
    };
    Snapshot {
        engine: Some(EngineState::Running),
        loaded: true,
        containers: Arc::new(vec![db, web]),
        volumes: Arc::new(vec![
            volume("blog_data", "blog"),
            volume("shop_data", "shop"),
        ]),
        ..Snapshot::default()
    }
}

/// The list with what is beside it, as the window has them.
struct Shown(Entity<List<Projects>>);

impl Render for Shown {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (list, beside) = self.0.views(cx);
        div()
            .size_full()
            .flex()
            .child(div().flex_1().min_w_0().h_full().child(list))
            .children(beside.map(|beside| div().w(px(420.)).h_full().child(beside)))
    }
}

fn show(
    snapshot: Snapshot,
    cx: &mut TestAppContext,
) -> (Entity<List<Projects>>, &mut VisualTestContext) {
    cx.update(|cx| {
        cx.set_global(Colors::of(WindowAppearance::Dark));
        menu::bind_keys(cx);
        list::bind_keys(cx);
        crate::text_field::bind_keys(cx);
    });
    let store = cx.new(|cx| Store::for_a_test(Snapshot::default(), cx));
    let (window, cx) = cx.add_window_view(|window, cx| {
        shown::set(window, cx);
        Shown(cx.new(|cx| List::new(store.clone(), cx)))
    });
    window.update(cx, |window, cx| window.0.set_on_screen(true, cx));
    store.update(cx, |store, cx| store.hear_for_a_test(snapshot, cx));
    cx.simulate_resize(size(px(900.), px(800.)));
    cx.run_until_parked();
    (window.read_with(cx, |window, _| window.0.clone()), cx)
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

fn open_menu(cx: &mut VisualTestContext) {
    press(point(px(60.), px(51.)), MouseButton::Right, cx);
}

#[gpui::test]
fn the_menu_opens_each_service(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (_, cx) = show(shop(folder.path()), cx);
    open_menu(cx);
    press_on("menu: Open in the Browser", cx);
    press_on("menu: web", cx);
    assert_eq!(cx.opened_url().as_deref(), Some("http://localhost:8080"));

    // What is on the disk no longer cannot be opened, nor pulled for.
    for (line, is_there) in [("menu: Open Folder", true), ("menu: Open Folder", false)] {
        if !is_there {
            fs::remove_dir_all(folder.path()).unwrap();
        }
        open_menu(cx);
        press_on(line, cx);
        assert_eq!(cx.debug_bounds("menu").is_none(), is_there);
    }
    press_on("menu: Pull and Recreate…", cx);
    assert!(cx.debug_bounds("menu").is_some());
}

#[gpui::test]
fn pulling_says_first_what_is_lost(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (_, cx) = show(shop(folder.path()), cx);
    open_menu(cx);
    press_on("menu: Pull and Recreate…", cx);
    assert!(cx.debug_bounds("update").is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("update").is_none());

    open_menu(cx);
    press_on("menu: Pull and Recreate…", cx);
    press_on("build", cx);
    cx.executor().allow_parking();
    press_on("update", cx);
    assert!(
        cx.debug_bounds("update").is_none(),
        "the work has its place"
    );
}

#[gpui::test]
fn volumes_go_only_after_they_were_named_twice(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (_, cx) = show(shop(folder.path()), cx);
    open_menu(cx);
    press_on("menu: Delete with Volumes…", cx);
    press_on("delete-all", cx);
    let (question, lost) = cx.pending_prompt().expect("a question");
    assert_eq!(question, "Delete shop and 1 volume?");
    assert!(lost.starts_with("shop_data. "), "{lost}");
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert!(cx.debug_bounds("delete-all").is_some(), "nothing has begun");
}

#[gpui::test]
fn an_empty_page_opens_a_compose_file(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let nothing = Snapshot {
        engine: Some(EngineState::Running),
        loaded: true,
        ..Snapshot::default()
    };
    let (list, cx) = show(nothing, cx);
    press_on("make-first", cx);
    // Enter goes on, and what is wrong is said before anything is asked.
    cx.simulate_input(&folder.path().display().to_string());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let form = |cx: &mut VisualTestContext| cx.debug_bounds("start-project").is_some();
    assert!(form(cx));
    let filled = cx.update(|window, cx| list.update(cx, |list, cx| list.make(window, cx)));
    let problem = filled.read_with(cx, |form, _| form.problem().unwrap_or_default());
    assert!(
        problem.starts_with("There is no compose.yaml in "),
        "{problem}"
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!form(cx));
}
