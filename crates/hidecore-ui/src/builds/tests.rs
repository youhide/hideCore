//! The page of builds: its menu and its forms, by the mouse and by the keyboard.

use std::sync::Arc;

use gpui::{MouseButton, TestAppContext, VisualTestContext, point, px};
use hidecore_client::new_build::Cache;
use hidecore_core::model::EngineState;

use super::*;
use crate::list::{List, Page};
use crate::trial::{Trial, answer, choose, failed, open, press, row};

fn build(name: &str, folder: Option<&str>, started: i64) -> Build {
    Build {
        id: format!("{name}-id"),
        state: BuildState::Done,
        images: vec![format!("{name}:1")],
        folder: folder.map(str::to_owned),
        file: "Dockerfile".into(),
        file_path: None,
        target: None,
        arguments: [("API_TOKEN".into(), "s3cr3t".into())].into(),
        platforms: None,
        labels: Default::default(),
        network: None,
        has_contexts: false,
        made: vec![format!("sha256:{name}")],
        source: None,
        started: Time {
            secs: started,
            nanos: 0,
        },
        ended: Some(Time {
            secs: started + 1,
            nanos: 0,
        }),
        steps: 1,
        cached: 0,
        warnings: 0,
    }
}

/// `shop`, whose image is there, `old`, whose name another image has since, and `far`,
/// from a repository.
fn show(cx: &mut TestAppContext) -> (Entity<Trial<Builds>>, &mut VisualTestContext) {
    let image = |id: &str, tag: &str| Image {
        id: id.into(),
        tags: vec![tag.into()],
        size: 0,
        created: 0,
        labels: Default::default(),
    };
    let builds = vec![
        build("shop", Some("/no/such/shop"), 300),
        build("old", Some("/no/such/old"), 200),
        build("far", None, 100),
    ];
    let snapshot = Snapshot {
        engine: Some(EngineState::Running),
        loaded: true,
        builds: Arc::new(builds),
        images: Arc::new(vec![
            image("sha256:shop", "shop:1"),
            image("sha256:newer", "old:1"),
        ]),
        ..Snapshot::default()
    };
    open(snapshot, cx)
}

fn list(trial: &Entity<Trial<Builds>>, cx: &VisualTestContext) -> Entity<List<Builds>> {
    trial.read_with(cx, |trial, _| trial.list.clone())
}

fn beside(trial: &Entity<Trial<Builds>>, cx: &VisualTestContext) -> bool {
    let list = list(trial, cx);
    trial.read_with(cx, |_, cx| list.views(cx).1.is_some())
}

#[gpui::test]
fn building_again_takes_only_its_own_name(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    press(row(0), MouseButton::Right, cx);
    choose("menu: Build Again", cx);
    assert!(!cx.has_pending_prompt() && beside(&trial, cx));
    let line = failed(&trial, cx).unwrap();
    assert!(line.starts_with("Could not build shop:1: "), "{line}");

    press(row(1), MouseButton::Right, cx);
    choose("menu: Build Again", cx);
    answer("old:1 is the name of an image here.", "Cancel", cx);
    assert_eq!(failed(&trial, cx), None);
    // With the keyboard, and it is the first of the menu.
    press(row(1), MouseButton::Left, cx);
    cx.simulate_keystrokes("menu enter");
    cx.run_until_parked();
    answer("Build old:1?", "Build", cx);
    assert!(failed(&trial, cx).is_some());

    // It is off without a folder.
    press(row(2), MouseButton::Right, cx);
    choose("menu: Build Again", cx);
    choose("menu: Show Image", cx);
    choose("menu: Open Folder", cx);
    assert_eq!(failed(&trial, cx), None);
}

#[gpui::test]
fn the_menu_leads_to_the_image_and_the_output(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    press(row(0), MouseButton::Right, cx);
    choose("menu: Show Image", cx);
    trial.read_with(cx, |trial, _| {
        let [ListEvent::Image(id)] = &trial.told[..] else {
            panic!("the image");
        };
        assert_eq!(id, "sha256:shop");
    });
    // That of the name is another one.
    press(row(1), MouseButton::Right, cx);
    choose("menu: Show Image", cx);
    assert_eq!(trial.read_with(cx, |trial, _| trial.told.len()), 1);
    choose("menu: Output", cx);
    assert!(beside(&trial, cx));
}

#[gpui::test]
fn the_form_builds_what_is_there(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    let list = list(&trial, cx);
    let form = cx.update(|window, cx| list.update(cx, |list, cx| list.make(window, cx)));
    let problem = |cx: &VisualTestContext| {
        let problem = form.read_with(cx, |form, _| form.problem());
        problem.unwrap_or_default().to_string()
    };
    cx.simulate_keystrokes("enter");
    assert_eq!(problem(cx), "It needs a folder.");
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().display().to_string();
    cx.simulate_input(&path);
    choose("build", cx);
    assert!(problem(cx).ends_with("Dockerfile."), "{}", problem(cx));
    std::fs::write(folder.path().join("Dockerfile"), "FROM scratch\n").unwrap();

    // Twice the same is a mistake, and its value stays out of the error.
    for _ in 0..2 {
        form.update_in(cx, |form, window, cx| {
            form.add_argument(["API_TOKEN", "s3cr3t"], window, cx)
        });
    }
    cx.run_until_parked();
    choose("build", cx);
    assert_eq!(problem(cx), "The argument API_TOKEN is there twice.");
    choose("drop-argument", cx);
    choose("build", cx);
    assert_eq!(problem(cx), "");
    let line = failed(&trial, cx);
    assert!(!line.unwrap_or_default().contains("s3cr3t"));
}

#[gpui::test]
fn the_cache_says_what_is_lost_before_it_goes(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    choose("page: Build Cache…", cx);
    assert!(beside(&trial, cx));
    assert!(cx.debug_bounds("clear-cache").is_none(), "it asks Docker");
    press(point(px(60.), px(500.)), MouseButton::Right, cx);
    choose("menu: Build Cache…", cx);
}

#[gpui::test]
fn the_cache_is_cleared_from_where_that_was_said(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    let store = trial.read_with(cx, |trial, _| trial.store.clone());
    let (pane, cx) = cx.add_window_view(|_, cx| CachePane::new(store, cx));
    let cache = |size, own| Ok(Cache { size, own });
    pane.update(cx, |pane, cx| pane.show(cache(0, 0), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("clear-cache").is_none(), "there is nothing");
    pane.update(cx, |pane, cx| pane.show(cache(5_000, 1_000), cx));
    cx.run_until_parked();
    choose("clear-cache", cx);
    let line = failed(&trial, cx).unwrap();
    assert!(
        line.starts_with("Could not clear the build cache: "),
        "{line}"
    );
}

#[test]
fn rows_of_steps_and_their_output() {
    let line = || hidecore_client::logs::LogLine {
        text: String::new(),
        time: None,
        is_error: false,
        source: "".into(),
    };
    let step = |lines: usize, error: bool| {
        let mut step = Step::default();
        step.lines.extend((0..lines).map(|_| line()));
        step.error = error.then(String::new);
        step
    };
    let steps = [step(2, false), step(0, false), step(1, true)];
    let all: Vec<_> = (0..).map_while(|at| super::row(&steps, at)).collect();
    assert_eq!(
        all,
        [
            Row::Step(0),
            Row::Line(0, 0),
            Row::Line(0, 1),
            Row::Step(1),
            Row::Step(2),
            Row::Line(2, 0),
            Row::Error(2),
        ]
    );
    assert_eq!(all.len(), steps.iter().map(rows).sum::<usize>());
}
