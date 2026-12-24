//! The page of images: its menu and its forms, by the mouse and by the keyboard.

use std::sync::Arc;

use gpui::{AppContext as _, MouseButton, TestAppContext, VisualTestContext, point, px};
use hidecore_client::model::{Container, ContainerState};
use hidecore_core::model::EngineState;

use super::*;
use crate::list::{List, Page};
use crate::trial::{self, Trial, answer, choose, failed, open, press, row};

fn image(name: &str, tags: &[&str]) -> Image {
    Image {
        id: format!("sha256:{name}"),
        tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        size: 1_000_000,
        created: 0,
        labels: Default::default(),
    }
}

/// `nginx`, of which there is `web`, `shop` with two names, and one without any.
fn show(cx: &mut TestAppContext) -> (Entity<Trial<Images>>, &mut VisualTestContext) {
    let web = Container {
        id: "web-id".into(),
        name: "web".into(),
        image: "nginx".into(),
        image_id: "sha256:nginx".into(),
        state: ContainerState::Running,
        health: None,
        exit_code: None,
        created: 0,
        ports: Vec::new(),
        volumes: Vec::new(),
        networks: Vec::new(),
        labels: Default::default(),
    };
    let images = vec![
        image("nginx", &["nginx:latest"]),
        image("shop", &["shop:1", "ghcr.io/ana/shop:1"]),
        image("bare", &[]),
    ];
    let snapshot = Snapshot {
        engine: Some(EngineState::Running),
        loaded: true,
        images: Arc::new(images),
        containers: Arc::new(vec![web]),
        ..Snapshot::default()
    };
    open(snapshot, cx)
}

fn list(trial: &Entity<Trial<Images>>, cx: &VisualTestContext) -> Entity<List<Images>> {
    trial.read_with(cx, |trial, _| trial.list.clone())
}

/// What is open beside the list.
fn beside(trial: &Entity<Trial<Images>>, cx: &VisualTestContext) -> bool {
    let list = list(trial, cx);
    trial.read_with(cx, |_, cx| list.views(cx).1.is_some())
}

#[gpui::test]
fn the_menu_leads_to_containers(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    press(row(0), MouseButton::Right, cx);
    choose("menu: Run…", cx);
    press(row(0), MouseButton::Right, cx);
    choose("menu: Show Container", cx);
    choose("menu: web", cx);
    trial.read_with(cx, |trial, _| {
        let [ListEvent::Run(image), ListEvent::Container(id)] = &trial.told[..] else {
            panic!("the image, and then its container");
        };
        assert_eq!((image.as_str(), id.as_str()), ("nginx:latest", "web-id"));
    });
    // Nothing is made of the other, and it is off.
    press(row(1), MouseButton::Right, cx);
    choose("menu: Show Container", cx);
    assert!(cx.debug_bounds("menu: web").is_none());
}

#[gpui::test]
fn pulling_again_asks_first(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    press(row(0), MouseButton::Right, cx);
    choose("menu: Pull Again…", cx);
    answer("Pull nginx:latest again?", "Cancel", cx);
    assert_eq!(failed(&trial, cx), None);
    press(row(0), MouseButton::Right, cx);
    choose("menu: Pull Again…", cx);
    answer("the one that has it stays without it", "Pull", cx);
    // How it goes is beside the list.
    assert!(beside(&trial, cx));
    let line = failed(&trial, cx).unwrap();
    assert!(line.starts_with("Could not pull nginx:latest: "), "{line}");

    // Of several names the user says which, with the keyboard too.
    press(row(1), MouseButton::Left, cx);
    cx.simulate_keystrokes("menu down down enter down enter");
    cx.run_until_parked();
    answer("Pull ghcr.io/ana/shop:1 again?", "Cancel", cx);
}

#[gpui::test]
fn the_form_pulls_what_is_named(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    let list = list(&trial, cx);
    let form = cx.update(|window, cx| list.update(cx, |list, cx| list.make(window, cx)));
    let problem = |cx: &VisualTestContext| form.read_with(cx, |form, _| form.problem());
    cx.simulate_keystrokes("enter");
    assert!(problem(cx).unwrap().contains("needs a name"));
    cx.simulate_input("No Such");
    assert_eq!(problem(cx), None, "typing goes on");
    choose("pull", cx);
    assert!(problem(cx).is_some() && !cx.has_pending_prompt());

    // One that is here has something to lose.
    cx.simulate_keystrokes("secondary-a");
    form.update_in(cx, |form, window, cx| {
        crate::form::Form::focus(form, window, cx)
    });
    cx.simulate_input("docker.io/library/nginx");
    cx.simulate_keystrokes("enter");
    answer("Pull nginx:latest again?", "Cancel", cx);
    assert!(beside(&trial, cx));
    form.update_in(cx, |form, window, cx| {
        crate::form::Form::focus(form, window, cx)
    });
    cx.simulate_input("alpine");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let line = failed(&trial, cx).unwrap();
    assert!(line.starts_with("Could not pull alpine:latest: "), "{line}");
}

#[gpui::test]
fn a_name_is_not_taken_without_a_word(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    press(row(1), MouseButton::Right, cx);
    choose("menu: Tag…", cx);
    // It has the keyboard.
    cx.simulate_input("nginx");
    cx.simulate_keystrokes("enter");
    answer(
        "Take the name nginx:latest from another image?",
        "Cancel",
        cx,
    );
    choose("name-it", cx);
    answer("It stays, without this name.", "Take Name", cx);
    assert!(beside(&trial, cx), "it failed, and what was typed stays");

    press(row(1), MouseButton::Right, cx);
    choose("menu: Tag…", cx);
    cx.simulate_keystrokes("escape");
    assert!(!beside(&trial, cx));
}

#[gpui::test]
fn a_push_says_where_it_goes(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    let form = |image: Image, cx: &mut VisualTestContext| {
        let store = trial.read_with(cx, |trial, _| trial.store.clone());
        cx.update(|window, cx| cx.new(|cx| NameForm::new(store, &image, For::Push, window, cx)))
    };
    // The name that says most, and Docker Hub has none without a user.
    let shop = form(image("shop", &["shop:1", "ghcr.io/ana/shop:1"]), cx);
    assert_eq!(shop.read_with(cx, |form, cx| form.goes(cx)), "ghcr.io");
    let nginx = form(image("nginx", &["nginx:latest"]), cx);
    nginx.update_in(cx, |form, window, cx| form.go_on(window, cx));
    let problem = nginx.read_with(cx, |form, _| form.problem()).unwrap();
    assert!(problem.contains("ana/nginx:latest"), "{problem}");

    press(row(1), MouseButton::Right, cx);
    choose("menu: Push…", cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let line = failed(&trial, cx).unwrap();
    assert!(
        line.starts_with("Could not push ghcr.io/ana/shop:1: "),
        "{line}"
    );
}

#[gpui::test]
fn a_file_asks_only_for_what_is_lost(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    let store = trial.read_with(cx, |trial, _| trial.store.clone());
    let load = |taken: Option<&[&str]>, cx: &mut VisualTestContext| {
        let taken = taken.map(|taken| taken.iter().map(|one| (*one).to_owned()).collect());
        cx.update(|_, cx| file::tests::chosen(store.clone(), taken, cx));
        cx.run_until_parked();
    };
    load(Some(&["shop:1"]), cx);
    answer("Load images.tar?", "Cancel", cx);
    assert_eq!(failed(&trial, cx), None);
    load(None, cx);
    answer("does not say which images", "Load", cx);
    let line = failed(&trial, cx).unwrap();
    assert!(line.starts_with("Could not load images.tar: "), "{line}");
    load(Some(&[]), cx);
    assert!(!cx.has_pending_prompt() && failed(&trial, cx).is_some());
}

#[gpui::test]
fn the_page_has_its_own(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    assert!(cx.debug_bounds("page: Load File…").is_some());
    press(point(px(60.), px(500.)), MouseButton::Right, cx);
    assert!(cx.debug_bounds("menu: Load File…").is_some());
    choose("menu: Pull Image", cx);
    assert!(beside(&trial, cx));
}

#[gpui::test]
fn one_without_a_name_is_still_saved_and_tagged(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    press(row(2), MouseButton::Right, cx);
    choose("menu: Pull Again", cx);
    assert!(!cx.has_pending_prompt() && !beside(&trial, cx));
    choose("menu: Save to File…", cx);
    assert!(cx.did_prompt_for_new_path());
    // Nothing begins until it is said where.
    assert!(!beside(&trial, cx));
    cx.simulate_new_path_selection(|folder| Some(folder.join("bare.tar")));
    cx.run_until_parked();
    assert!(beside(&trial, cx));
    let line = failed(&trial, cx).unwrap();
    assert!(line.starts_with("Could not save sha256:bare: "), "{line}");
}

#[gpui::test]
fn on_another_computer_no_file_of_this_one_is_offered(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    trial::go_far(&trial, cx);
    let list = list(&trial, cx);
    let labels = trial::menu_of(&list, "sha256:nginx", cx);
    for there in ["Run…", "Pull Again…", "Delete on nas…"] {
        assert!(
            labels.iter().any(|label| label == there),
            "{there}: {labels:?}"
        );
    }
    for here in ["Files", "Save"] {
        assert!(
            !labels.iter().any(|label| label.contains(here)),
            "{labels:?}"
        );
    }

    press(row(0), MouseButton::Right, cx);
    choose("menu: Pull Again…", cx);
    answer("Pull nginx:latest again on nas?", "Pull on nas", cx);
    let line = failed(&trial, cx).unwrap();
    assert!(
        line.starts_with("Could not pull nginx:latest on nas: "),
        "{line}"
    );

    cx.update(|window, cx| list.update(cx, |list, cx| list.make(window, cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("pull").is_some());
    assert!(cx.debug_bounds("load").is_none());
}
