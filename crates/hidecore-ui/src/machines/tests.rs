//! The menu of a machine, as the mouse finds it.

use std::sync::Arc;

use gpui::{
    AnyView, AppContext, Context, Entity, IntoElement, Modifiers, MouseButton, ParentElement,
    Pixels, Point, Render, Styled, TestAppContext, VisualTestContext, Window, WindowAppearance,
    div, point, px, size,
};
use hidecore_core::guest::Protocol;
use hidecore_core::machine::{Choices, Port, Share};
use hidecore_core::model::EngineState;

use super::*;
use crate::list::{self, List, Page};
use crate::shown;
use crate::store::Store;
use crate::table;
use crate::theme::Colors;

fn machine(name: &str, shares: Option<&[&str]>) -> Machine {
    let share = |path: &&str| Share {
        path: (*path).to_owned(),
        read_only: false,
    };
    Machine {
        name: name.into(),
        distro: "ubuntu".into(),
        release: "26.04".into(),
        running: false,
        ports: Vec::new(),
        shells: 0,
        windows: 0,
        left: Vec::new(),
        rest: Default::default(),
        choices: Choices {
            shares: shares.map(|shares| shares.iter().map(share).collect()),
            ..Choices::default()
        },
        ssh: Default::default(),
        commands: false,
        snapshots: Vec::new(),
        clones: false,
    }
}

struct Shown(Entity<List<Machines>>);

impl Render for Shown {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (list, beside): (AnyView, _) = self.0.views(cx);
        div()
            .size_full()
            .flex()
            .child(div().flex_1().min_w_0().h_full().child(list))
            .children(beside.map(|beside| div().w(px(360.)).h_full().child(beside)))
    }
}

/// `alone`, which sees no folder, and `work`, which sees one.
fn show(cx: &mut TestAppContext) -> (Entity<List<Machines>>, &mut VisualTestContext) {
    let machines = vec![
        machine("alone", Some(&[])),
        machine("work", Some(&["/srv/shop"])),
    ];
    show_these(machines, EngineState::Running, cx)
}

fn show_these(
    machines: Vec<Machine>,
    engine: EngineState,
    cx: &mut TestAppContext,
) -> (Entity<List<Machines>>, &mut VisualTestContext) {
    cx.update(|cx| {
        cx.set_global(Colors::of(WindowAppearance::Dark));
        crate::menu::bind_keys(cx);
        list::bind_keys(cx);
    });
    let snapshot = Snapshot {
        engine: Some(engine),
        machines: Arc::new(machines),
        ..Snapshot::default()
    };
    let store = cx.new(|cx| Store::for_a_test(snapshot, cx));
    let (shown, cx) = cx.add_window_view(|window, cx| {
        shown::set(window, cx);
        let list = cx.new(|cx| List::new(store, cx));
        list.set_on_screen(true, cx);
        list.set_filter("", cx);
        Shown(list)
    });
    cx.simulate_resize(size(px(900.), px(600.)));
    (shown.read_with(cx, |shown, _| shown.0.clone()), cx)
}

fn press(at: Point<Pixels>, button: MouseButton, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.simulate_mouse_down(at, button, Modifiers::default());
    cx.simulate_mouse_up(at, button, Modifiers::default());
    cx.run_until_parked();
}

/// Opens the menu of a row, counted from 0, and chooses lines of it.
fn choose(index: usize, lines: &[&'static str], cx: &mut VisualTestContext) {
    let row = point(px(60.), px(31. + (index as f32 + 0.5) * table::ROW_HEIGHT));
    press(row, MouseButton::Right, cx);
    for line in lines {
        let bounds = cx.debug_bounds(line).expect(line);
        press(bounds.center(), MouseButton::Left, cx);
    }
}

#[gpui::test]
fn the_menu_shows_the_files_of_a_machine(cx: &mut TestAppContext) {
    let (list, cx) = show(cx);
    let shows = |cx: &VisualTestContext| {
        let pane = list
            .read_with(cx, |list, cx| list.pane(cx))
            .expect("a pane");
        let pane = pane.downcast::<MachinePane>().unwrap();
        pane.read_with(cx, |pane, _| pane.shows_files())
    };
    choose(1, &["menu: Files"], cx);
    assert!(shows(cx));
    // The next one has its own, in the same tab.
    let first = point(px(60.), px(31. + 0.5 * table::ROW_HEIGHT));
    press(first, MouseButton::Left, cx);
    assert!(shows(cx));
}

#[gpui::test]
fn files_wait_for_an_engine_that_wakes_up(cx: &mut TestAppContext) {
    for (engine, offers) in [(EngineState::Stopped, true), (EngineState::Starting, false)] {
        let (_, cx) = show_these(vec![machine("work", None)], engine, cx);
        choose(0, &["menu: Files"], cx);
        assert_eq!(
            cx.debug_bounds("wake-files").is_some(),
            offers,
            "{engine:?}"
        );
    }
}

#[gpui::test]
fn the_folders_it_sees_open_here(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().to_str().unwrap();
    let line: &'static str = format!("menu: {path}").leak();
    let machines = vec![
        machine("alone", Some(&[])),
        machine("work", Some(&[path, "/srv/shop"])),
    ];
    let (_, cx) = show_these(machines, EngineState::Running, cx);
    choose(1, &["menu: Open Shared Folder", line], cx);
    assert_eq!(cx.opened_path(), Some(folder.path().into()));
    assert!(!cx.has_pending_prompt());
    // One that is gone is said to be, where the system would do nothing.
    choose(1, &["menu: Open Shared Folder", "menu: /srv/shop"], cx);
    assert_eq!(cx.opened_path(), Some(folder.path().into()));
    let (what, _) = cx.pending_prompt().expect("it says so");
    assert_eq!(what, "/srv/shop is not here");
    cx.simulate_prompt_answer("OK");
    cx.run_until_parked();
    choose(0, &["menu: Open Shared Folder"], cx);
    assert!(cx.debug_bounds("menu: /srv/shop").is_none());
}

#[gpui::test]
fn its_pages_open_in_the_browser_while_it_runs(cx: &mut TestAppContext) {
    let port = |port| Port {
        port,
        protocol: Protocol::Tcp,
        taken: false,
    };
    let up = Machine {
        running: true,
        ports: vec![port(3000)],
        ..machine("work", None)
    };
    let off = Machine {
        running: false,
        ..up.clone()
    };
    let menu = |item: &Machine| {
        let extras = Machines::extras(item, &Snapshot::default());
        let Some(Extra::Item(offer)) = extras.into_iter().next() else {
            panic!("the pages come first");
        };
        offer
    };
    let cx = cx.add_empty_window();
    let store = cx.new(|cx| Store::for_a_test(Snapshot::default(), cx));
    assert_eq!(menu(&off).off.as_deref(), Some(NOT_UP));
    let offer = menu(&up);
    assert!(offer.off.is_none() && offer.label == "Open in the Browser");
    let Does::Call(call) = offer.does else {
        panic!("there is only one");
    };
    cx.update(|window, cx| call(&store, window, cx));
    assert_eq!(cx.opened_url().as_deref(), Some("http://localhost:3000"));
}

#[gpui::test]
fn the_command_is_copied_once_ssh_knows_the_machine(cx: &mut TestAppContext) {
    let home = tempfile::tempdir().unwrap();
    let config = || ssh::Config::new(home.path(), &home.path().join(".hidecore"));
    let item = machine("work", None);
    let store = cx.new(|cx| Store::for_a_test(Snapshot::default(), cx));
    let cx = cx.add_empty_window();
    let mut press = |missing, answer: Option<&str>| {
        cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
        let Does::Call(call) = ssh_offer(&item, missing).does else {
            panic!("it does it itself");
        };
        cx.update(|window, cx| call(&store, window, cx));
        assert_eq!(cx.has_pending_prompt(), answer.is_some());
        if let Some(answer) = answer {
            cx.simulate_prompt_answer(answer);
            cx.run_until_parked();
        }
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap()
    };
    assert_eq!(press(Some(config()), Some("Cancel")), "before");
    assert!(!config().is_set_up().unwrap());
    let command = "ssh work.hidecore";
    assert_eq!(press(Some(config()), Some("Add the Line")), command);
    assert!(config().is_set_up().unwrap());
    assert_eq!(press(None, None), command);
}
