//! The forms as the volume's pane and its menu open them. There is no engine: what it would say
//! of the volume is given to the form.

use std::sync::Arc;

use gpui::{MouseButton, TestAppContext, VisualTestContext};
use hidecore_client::model::{Container, ContainerState, Volume};
use hidecore_core::machine;
use hidecore_core::model::EngineState;
use hidecore_core::volumes::{KeptVolume, OfVolume, Program, User};

use super::*;
use crate::form::AnyForm;
use crate::list::Verb;
use crate::trial::{self, Trial, choose, press, row};

const GB: u64 = 1_000_000_000;

fn kept(name: &str, at: u64) -> VolumeSnapshot {
    VolumeSnapshot {
        snapshot: machine::Snapshot {
            name: name.into(),
            at,
            size: 2 * GB,
        },
        of: OfVolume {
            made: 1_765_000_000,
            labels: [(PROJECT.to_owned(), "shop".to_owned())].into(),
            ..OfVolume::default()
        },
    }
}

fn volume(name: &str, is_elsewhere: bool) -> Volume {
    Volume {
        name: name.into(),
        driver: "local".into(),
        created: "2025-12-06T05:46:40Z".into(),
        labels: Default::default(),
        is_elsewhere,
    }
}

/// `data`, which `db` has, with two snapshots, `nfs` that can have none, and `plain`. Of `old`
/// there is only a snapshot.
fn snapshot() -> Snapshot {
    let container = Container {
        id: "db-id".into(),
        name: "db".into(),
        image: "postgres".into(),
        image_id: String::new(),
        state: ContainerState::Running,
        health: None,
        exit_code: None,
        created: 0,
        ports: Vec::new(),
        volumes: vec!["data".into()],
        networks: Vec::new(),
        labels: Default::default(),
    };
    let of = |volume: &str, is_there, snapshots| KeptVolume {
        volume: volume.into(),
        is_there,
        snapshots,
    };
    Snapshot {
        engine: Some(EngineState::Running),
        loaded: true,
        volumes: Arc::new(vec![
            volume("data", false),
            volume("nfs", true),
            volume("plain", false),
        ]),
        containers: Arc::new(vec![container]),
        volume_sizes: Arc::new([("data".to_owned(), GB)].into()),
        kept_volumes: Arc::new(vec![
            of(
                "data",
                true,
                vec![kept("first", 1_766_000_000), kept("second", 1_766_100_000)],
            ),
            // As it was read before Docker told that it is gone.
            of("old", true, vec![kept("last", 1_766_000_000)]),
        ]),
        ..Snapshot::default()
    }
}

const DATA: usize = 0;
const OLD: usize = 2;
const PLAIN: usize = 3;

type Shown = Entity<Trial<Volumes>>;

fn show(cx: &mut TestAppContext) -> (Shown, &mut VisualTestContext) {
    trial::open::<Volumes>(snapshot(), cx)
}

fn form<F: 'static>(trial: &Shown, cx: &mut VisualTestContext) -> Entity<F> {
    let pane = trial.read_with(cx, |trial, cx| trial.list.read(cx).pane(cx));
    let form = pane.expect("it is open").downcast::<AnyForm>();
    let form = form.expect("a form");
    form.read_with(cx, |form, _| form.form()).expect("of ours")
}

fn user(name: &str, writes: bool, goes: bool) -> User {
    User {
        runs: Program {
            container: name.into(),
            image: "postgres:18".into(),
            image_id: "sha256:a".into(),
        },
        is_up: true,
        writes,
        goes,
        also: Vec::new(),
    }
}

/// `data` as the engine sees it, with `size` bytes on a disk that does not clone.
fn now(size: u64, containers: Vec<User>) -> VolumeNow {
    VolumeNow {
        made: Some(1_765_000_000),
        refused: None,
        labels: [(PROJECT.to_owned(), "shop".to_owned())].into(),
        clones: false,
        size,
        room: 100 * GB,
        containers,
        snapshots: vec![kept("first", 1_766_000_000), kept("second", 1_766_100_000)],
    }
}

fn is(form: &Entity<VolumeForm>, now: VolumeNow, cx: &mut VisualTestContext) {
    form.update(cx, |form, cx| {
        (form.seen, form.problem) = (Seen::Is(Box::new(now)), None);
        cx.notify();
    });
    cx.run_until_parked();
}

fn asks(form: &Entity<VolumeForm>, cx: &mut VisualTestContext) -> SnapshotJob {
    form.read_with(cx, |form, cx| {
        let Seen::Is(now) = &form.seen else {
            panic!("it was not looked at");
        };
        form.asked(now, form.name.read(cx).text().to_owned())
    })
}

/// Why it does not begin.
fn refuses(form: &Entity<VolumeForm>, cx: &mut VisualTestContext) -> String {
    choose("go", cx);
    form.read_with(cx, |form, _| {
        form.problem.clone().unwrap_or_default().into()
    })
}

#[gpui::test]
fn each_row_offers_what_can_be_done_with_it(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    let list = trial.read_with(cx, |trial, _| trial.list.clone());
    let offers = |id: &str, what: &str, cx: &mut VisualTestContext| {
        let menu = trial::menu_of(&list, id, cx);
        menu.iter().any(|line| line.starts_with(what))
    };
    for (id, take, duplicate, delete) in [
        ("data", true, true, true),
        ("nfs", false, true, true),
        ("plain", true, true, true),
        ("old", false, false, true),
    ] {
        assert_eq!(offers(id, "Take a Snapshot…", cx), take, "{id}");
        assert_eq!(offers(id, "Duplicate…", cx), duplicate, "{id}");
        assert_eq!(offers(id, "Export to a File…", cx), duplicate, "{id}");
        assert_eq!(offers(id, "Delete…", cx), delete, "{id}");
    }
    press(row(DATA), MouseButton::Left, cx);
    assert!(cx.debug_bounds("take-snapshot").is_some());
    assert!(cx.debug_bounds("back-second").is_some());
    press(row(OLD), MouseButton::Left, cx);
    assert!(cx.debug_bounds("take-snapshot").is_none());
    assert!(cx.debug_bounds("back-last").is_some());

    // Those of another computer are its own.
    trial::go_far(&trial, cx);
    press(row(DATA), MouseButton::Left, cx);
    assert!(cx.debug_bounds("take-snapshot").is_none());
    assert!(!offers("data", "Take a Snapshot…", cx));
}

#[test]
fn a_row_says_what_is_left_and_what_it_takes() {
    let snapshot = snapshot();
    let rows = Volumes::find(&snapshot, "", Volumes::COLUMNS[0].0, false);
    let names: Vec<_> = rows.iter().map(VolumeRow::name).collect();
    assert_eq!(names, ["data", "nfs", "old", "plain"]);
    let cell = |row: usize, column: usize| {
        let column = Volumes::COLUMNS[column].0;
        match Volumes::cell(&rows[row], column, &snapshot, 0) {
            crate::list::Cell::Text(text) | crate::list::Cell::Muted(text) => text,
            _ => panic!("no text"),
        }
    };
    assert_eq!(cell(DATA, 1), "5.0 GB");
    assert_eq!(cell(DATA, 2), "1 container");
    assert_eq!(cell(OLD, 1), "2.0 GB");
    assert_eq!(cell(OLD, 2), "Deleted, 1 snapshot");
    assert_eq!(cell(PLAIN, 1), "");
    use crate::pane::HasFacts;
    assert_eq!(
        Volumes::about(&rows[DATA], &snapshot),
        "1.0 GB, and 4.0 GB in 2 snapshots"
    );
    assert_eq!(
        Volumes::about(&rows[OLD], &snapshot),
        "Deleted  2.0 GB in 1 snapshot"
    );

    let (question, _) = Volumes::question(Verb::Delete, &rows[OLD]);
    assert_eq!(question, "Delete 1 snapshot of old?");
    let lost = Volumes::lost(Verb::Delete, &rows);
    assert!(lost.contains("The snapshots of data stay."), "{lost}");
    assert!(lost.contains("Of old there are only"), "{lost}");
    assert_eq!(they_stay(["plain", "nfs"], &snapshot), None);
    let stay = they_stay(["plain", "data"], &snapshot);
    assert_eq!(stay.unwrap(), "The snapshots of data stay, in Volumes.");

    // The first volumes of a list that is cut are not all there are.
    let mut cut = snapshot;
    cut.all.volumes = Some(9000);
    assert_eq!(
        Volumes::find(&cut, "old", Volumes::COLUMNS[0].0, false).len(),
        0
    );
}

#[gpui::test]
fn who_writes_to_it_stands_still_or_stops(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    press(row(DATA), MouseButton::Right, cx);
    choose("menu: Take a Snapshot…", cx);
    let form = form::<VolumeForm>(&trial, cx);
    // Without the engine nobody knows who writes to it.
    assert!(refuses(&form, cx).starts_with("Could not look at data: "));
    let quiet = |now: VolumeNow, cx: &mut VisualTestContext| {
        is(&form, now, cx);
        match asks(&form, cx) {
            SnapshotJob::Take { quiet, .. } => quiet,
            other => panic!("{other:?}"),
        }
    };
    let db = || vec![user("db", true, false)];
    let choice = |form: &Entity<VolumeForm>, cx: &mut VisualTestContext| {
        form.read_with(cx, |form, _| match &form.seen {
            Seen::Is(now) => matches!(form.meanwhile(now), Meanwhile::Is(_, true)),
            _ => false,
        })
    };
    assert_eq!(quiet(now(GB, db()), cx), Quiet::Pause);
    assert!(!choice(&form, cx));
    let reads = vec![user("web", false, false)];
    assert_eq!(quiet(now(50 * GB, reads), cx), Quiet::Short);
    assert_eq!(quiet(now(2 * GB, db()), cx), Quiet::Stop);
    assert!(choice(&form, cx));
    form.update(cx, |form, _| form.pause = true);
    assert_eq!(quiet(now(2 * GB, db()), cx), Quiet::Pause);
    // Whatever was chosen: it would take longer than any is paused.
    assert_eq!(quiet(now(50 * GB, db()), cx), Quiet::Stop);
    assert!(!choice(&form, cx));
    form.update(cx, |form, _| form.pause = false);
    // What Docker deletes when it stops can be paused only.
    let once = || vec![user("once", true, true)];
    assert_eq!(quiet(now(2 * GB, once()), cx), Quiet::Pause);
    assert!(!choice(&form, cx));
    is(&form, now(50 * GB, once()), cx);
    assert!(refuses(&form, cx).contains("Docker deletes once when it stops"));
    let clones = VolumeNow {
        clones: true,
        room: 0,
        ..now(50 * GB, db())
    };
    assert_eq!(quiet(clones, cx), Quiet::Pause);

    let full = VolumeNow {
        room: GB / 2,
        ..now(GB, db())
    };
    is(&form, full, cx);
    assert_eq!(refuses(&form, cx), "There is too little room on the disk.");
    is(&form, now(GB, db()), cx);
    form.update(cx, |form, cx| {
        form.name.update(cx, |name, cx| name.set_text("first", cx));
    });
    assert_eq!(
        refuses(&form, cx),
        "The name: the volume has a snapshot called that."
    );
    cx.update(|window, cx| {
        let name = form.read(cx).name.clone();
        name.update(cx, |name, cx| name.focus(window, cx));
    });
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("before");
    cx.simulate_keystrokes("enter");
    let line = trial::failed(&trial, cx).unwrap();
    assert!(
        line.starts_with("Could not take a snapshot of data: "),
        "{line}"
    );
}

#[gpui::test]
fn who_has_it_by_now_is_looked_at_again(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    press(row(DATA), MouseButton::Right, cx);
    choose("menu: Take a Snapshot…", cx);
    let form = form::<VolumeForm>(&trial, cx);
    is(&form, now(GB, Vec::new()), cx);
    let store = trial.read_with(cx, |trial, _| trial.store.clone());
    let hear = |snapshot: Snapshot, cx: &mut VisualTestContext| {
        store.update(cx, |store, cx| store.hear_for_a_test(snapshot, cx));
        cx.run_until_parked();
        form.read_with(cx, |form, _| matches!(form.seen, Seen::Is(_)))
    };
    assert!(hear(snapshot(), cx), "nothing is new");
    let mut other = snapshot();
    Arc::make_mut(&mut other.containers)[0].state = ContainerState::Exited;
    assert!(!hear(other, cx));
}

#[gpui::test]
fn going_back_keeps_what_is_there_unless_told(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    press(row(DATA), MouseButton::Left, cx);
    choose("back-first", cx);
    let form = form::<VolumeForm>(&trial, cx);
    is(&form, now(GB, vec![user("db", true, false)]), cx);
    let keeps = |cx: &mut VisualTestContext| match asks(&form, cx) {
        SnapshotJob::Back { snapshot, keep, .. } => {
            assert_eq!(snapshot, "first");
            keep
        }
        other => panic!("{other:?}"),
    };
    assert!(keeps(cx).is_some());
    choose("keep", cx);
    assert_eq!(keeps(cx), None);
    // It would be gone, and with it what it runs.
    is(&form, now(GB, vec![user("once", false, true)]), cx);
    assert!(refuses(&form, cx).starts_with("Docker deletes once when it stops"));
    let mut without = now(GB, Vec::new());
    without.snapshots.remove(0);
    is(&form, without, cx);
    assert_eq!(
        refuses(&form, cx),
        "The snapshot first is not there any more."
    );
    is(&form, now(GB, Vec::new()), cx);
    choose("go", cx);
    let line = trial::failed(&trial, cx).unwrap();
    assert!(
        line.starts_with("Could not take data back to first: "),
        "{line}"
    );
}

#[gpui::test]
fn one_that_is_deleted_is_made_again_or_gives_a_second_one(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    let gone = || VolumeNow {
        made: None,
        size: 0,
        snapshots: vec![kept("last", 1_766_000_000)],
        ..now(0, Vec::new())
    };
    press(row(OLD), MouseButton::Left, cx);
    choose("back-last", cx);
    let back = form::<VolumeForm>(&trial, cx);
    is(&back, gone(), cx);
    // There is nothing to keep.
    assert!(cx.debug_bounds("keep").is_none());
    assert!(matches!(
        asks(&back, cx),
        SnapshotJob::Back { keep: None, .. }
    ));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    press(row(OLD), MouseButton::Left, cx);
    choose("second-last", cx);
    let second = form::<VolumeForm>(&trial, cx);
    is(&second, gone(), cx);
    let expected = SnapshotJob::Copy {
        volume: "old".into(),
        from: Some("last".into()),
        to: "old-copy".into(),
        quiet: Quiet::Short,
    };
    assert_eq!(asks(&second, cx), expected);
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("data");
    assert_eq!(
        refuses(&second, cx),
        "The name: there is a volume named data already."
    );
}

#[gpui::test]
fn a_duplicate_is_the_engine_s_copy(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    press(row(DATA), MouseButton::Right, cx);
    choose("menu: Duplicate…", cx);
    let form = form::<VolumeForm>(&trial, cx);
    is(&form, now(2 * GB, vec![user("db", true, false)]), cx);
    let expected = SnapshotJob::Copy {
        volume: "data".into(),
        from: None,
        to: "data-copy".into(),
        quiet: Quiet::Stop,
    };
    assert_eq!(asks(&form, cx), expected);
}

#[gpui::test]
fn the_snapshots_go_with_the_volume_only_if_told(cx: &mut TestAppContext) {
    let (trial, cx) = show(cx);
    press(row(DATA), MouseButton::Right, cx);
    choose("menu: Delete…", cx);
    let form = form::<DeleteVolume>(&trial, cx);
    let action = |cx: &mut VisualTestContext| form.read_with(cx, |form, _| form.action());
    assert_eq!(action(cx), Action::RemoveVolume("data".into()));
    choose("with-snapshots", cx);
    let both = vec!["first".to_owned(), "second".to_owned()];
    let all = Action::RemoveVolumeAndSnapshots("data".into(), both);
    assert_eq!(action(cx), all);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // One without any is asked for as before, and so is what is left of one.
    press(row(PLAIN), MouseButton::Right, cx);
    choose("menu: Delete…", cx);
    trial::answer("Delete the volume plain?", "Cancel", cx);
    press(row(OLD), MouseButton::Right, cx);
    choose("menu: Delete…", cx);
    trial::answer("Delete 1 snapshot of old?", "Cancel", cx);
    press(row(DATA), MouseButton::Left, cx);
    choose("delete-first", cx);
    trial::answer("Delete the snapshot first of data?", "Cancel", cx);
}
