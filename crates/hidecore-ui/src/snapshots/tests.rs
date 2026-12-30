//! The forms as the machine's pane and its menu open them.

use std::sync::Arc;

use gpui::{MouseButton, TestAppContext, VisualTestContext, px, size};
use hidecore_client::live::Snapshot;
use hidecore_core::machine::{self, Choices, Share};
use hidecore_core::model::EngineState;

use hidecore_client::show::AnyMachine;

use super::*;
use crate::form::AnyForm;
use crate::list::Verb;
use crate::trial::{self, Trial, choose, press, row};

/// `work`, with two snapshots, on a disk that can clone or not, and `other` without any.
fn machines(running: bool, clones: bool) -> Vec<Machine> {
    let snapshot = |name: &str, at| machine::Snapshot {
        name: name.into(),
        at,
        size: 2_000_000_000,
    };
    let machine = |name: &str, snapshots| Machine {
        name: name.into(),
        distro: "ubuntu".into(),
        release: "26.04".into(),
        running,
        ports: Vec::new(),
        shells: 0,
        windows: 0,
        left: Vec::new(),
        rest: Default::default(),
        choices: Choices {
            shares: Some(vec![Share {
                path: "/srv/shop".into(),
                read_only: false,
            }]),
            ..Choices::default()
        },
        ssh: Default::default(),
        commands: false,
        snapshots,
        clones,
    };
    vec![
        machine("other", Vec::new()),
        machine(
            "work",
            vec![
                snapshot("first", 1_766_000_000),
                snapshot("second", 1_766_100_000),
            ],
        ),
    ]
}

fn show(
    running: bool,
    clones: bool,
    cx: &mut TestAppContext,
) -> (Entity<Trial<Machines>>, &mut VisualTestContext) {
    let state = Snapshot {
        engine: Some(EngineState::Running),
        machines: Arc::new(machines(running, clones)),
        ..Snapshot::default()
    };
    let (trial, cx) = trial::open(state, cx);
    // All of the pane is in sight.
    cx.simulate_resize(size(px(900.), px(1600.)));
    (trial, cx)
}

fn form(trial: &Entity<Trial<Machines>>, cx: &mut VisualTestContext) -> Entity<SnapshotForm> {
    let beside = trial.read_with(cx, |trial, cx| trial.list.read(cx).pane(cx));
    let form = beside.expect("it is open").downcast::<AnyForm>();
    form.expect("a form")
        .read_with(cx, |form, _| form.form())
        .expect("of ours")
}

/// What it would ask the engine for.
fn asks(form: &Entity<SnapshotForm>, cx: &mut VisualTestContext) -> MachineJob {
    form.read_with(cx, |form, cx| {
        let all = &form.store.read(cx).snapshot().machines;
        let machine = all.iter().find(|one| one.name == form.machine).unwrap();
        form.asked(machine, form.name.read(cx).text().to_owned())
    })
}

#[gpui::test]
fn the_pane_goes_back_and_keeps_what_is_there_where_that_costs_nothing(cx: &mut TestAppContext) {
    let (trial, cx) = show(true, true, cx);
    press(row(1), MouseButton::Left, cx);
    choose("back-first", cx);
    let form = form(&trial, cx);
    let MachineJob::Back {
        name,
        snapshot,
        keep: Some(keep),
    } = asks(&form, cx)
    else {
        panic!("{:?}", asks(&form, cx));
    };
    assert_eq!((&*name, &*snapshot), ("work", "first"));
    check_snapshot_name(&keep).unwrap();
    choose("keep", cx);
    let asked = asks(&form, cx);
    assert!(matches!(asked, MachineJob::Back { keep: None, .. }));
    choose("go", cx);
    // There is no engine to do it.
    let line = trial::failed(&trial, cx).unwrap();
    assert!(line.contains("take work back to first"), "{line}");
}

#[gpui::test]
fn a_whole_copy_of_what_is_there_is_not_kept_unasked(cx: &mut TestAppContext) {
    let (trial, cx) = show(true, false, cx);
    press(row(1), MouseButton::Left, cx);
    choose("back-second", cx);
    let form = form(&trial, cx);
    let asked = asks(&form, cx);
    assert!(matches!(asked, MachineJob::Back { keep: None, .. }));
    // Too little room is said before anything is begun.
    form.update(cx, |form, cx| {
        form.room = Room::Is(Measured {
            size: 1,
            room: 1_000_000_000,
            moves: None,
        });
        cx.notify();
    });
    cx.run_until_parked();
    choose("go", cx);
    form.read_with(cx, |form, cx| {
        let problem = form.problem.clone().unwrap_or_default();
        assert_eq!(problem, "There is too little room on the disk.");
        assert_eq!(form.store.read(cx).works(Machines::NAME).count(), 0);
    });
}

#[gpui::test]
fn a_second_machine_has_a_name_of_its_own(cx: &mut TestAppContext) {
    let (trial, cx) = show(false, true, cx);
    press(row(1), MouseButton::Left, cx);
    choose("second-first", cx);
    let form = form(&trial, cx);
    let asked = asks(&form, cx);
    let expected = MachineJob::Copy {
        name: "work".into(),
        from: Some("first".into()),
        to: "work-2".into(),
        stop: false,
    };
    assert_eq!(asked, expected);
    form.update(cx, |form, cx| {
        form.name.update(cx, |name, cx| name.set_text("other", cx));
        form.go(cx);
        let problem = form.problem.clone().unwrap_or_default();
        assert_eq!(problem, "The name: there is a machine called other.");
    });
}

#[gpui::test]
fn the_menu_takes_one_and_says_that_it_shuts_the_machine_down(cx: &mut TestAppContext) {
    let (trial, cx) = show(true, false, cx);
    press(row(1), MouseButton::Right, cx);
    choose("menu: Take a Snapshot…", cx);
    let form = form(&trial, cx);
    assert!(matches!(
        asks(&form, cx),
        MachineJob::Snapshot { stop: true, .. }
    ));
    form.update(cx, |form, cx| {
        form.name.update(cx, |name, cx| name.set_text("first", cx));
        form.go(cx);
        let problem = form.problem.clone().unwrap_or_default();
        assert_eq!(problem, "The name: work has a snapshot called first.");
    });
}

#[gpui::test]
fn deleting_one_is_asked_for_and_deleting_the_machine_counts_them(cx: &mut TestAppContext) {
    let (_, cx) = show(true, true, cx);
    press(row(1), MouseButton::Left, cx);
    choose("delete-first", cx);
    trial::answer("Delete the snapshot first of work?", "Cancel", cx);
    let all: Vec<_> = machines(true, true)
        .into_iter()
        .map(AnyMachine::Linux)
        .collect();
    let (_, lost) = Machines::question(Verb::Delete, &all[1]);
    assert!(lost.contains("So are the 2 snapshots."), "{lost}");
    let (_, lost) = Machines::question(Verb::Delete, &all[0]);
    assert!(!lost.contains("snapshot"), "{lost}");
}
