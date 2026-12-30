use std::os::unix::process::ExitStatusExt;
use std::process::Command;
use std::time::{Duration, Instant};

use rustix::process::Signal;

use super::*;

/// How many more steps the agent takes before it ends, in a process that is to end so.
const STEPS: &str = "HIDECORE_TEST_STEPS";

thread_local! {
    static LEFT: std::cell::Cell<Option<u32>> =
        std::cell::Cell::new(std::env::var(STEPS).ok().and_then(|steps| steps.parse().ok()));
}

/// Ends the process on the spot, as a crash does: nothing is cleaned up.
pub(super) fn step() {
    match LEFT.get() {
        Some(0) => {
            let this = rustix::process::getpid();
            rustix::process::kill_process(this, Signal::KILL).unwrap();
            // It may be another thread that gets it first.
            loop {
                std::thread::park();
            }
        }
        Some(left) => LEFT.set(Some(left - 1)),
        None => {}
    }
}

const THE_MACHINE: &str = "ubuntu";

/// Files that are all there and all of one time, or not.
fn put(root: &Path, time: &str) {
    for number in 0..5 {
        let folder = root.join(format!("folder-{number}"));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("file"), time).unwrap();
    }
}

/// Which time a machine's or a snapshot's files are of. They have to be whole.
fn time_of(root: &Path) -> String {
    let read = |number| fs::read_to_string(root.join(format!("folder-{number}/file"))).unwrap();
    let time = read(0);
    assert!((1..5).all(|number| read(number) == time), "{root:?}");
    assert_eq!(fs::read_dir(root).unwrap().count(), 5);
    time
}

/// A machine as it is now, with a snapshot of then.
fn machines() -> tempfile::TempDir {
    let machines = tempfile::tempdir().unwrap();
    let machine = machines.path().join(THE_MACHINE);
    put(&machine.join(ROOT), "now");
    let then = folder(&machine, "then");
    put(&then.join(ROOT), "then");
    write(&then.join(ABOUT), &Taken::new("then", 1, Owner::Host)).unwrap();
    machines
}

/// Where the files are that go back: a machine's own are in its folder, a volume's are Docker's.
fn files_of(what: &str, machines: &Path) -> PathBuf {
    if what.starts_with("volume") {
        machines.with_file_name("volumes").join("_data")
    } else {
        machines.join(THE_MACHINE).join(ROOT)
    }
}

/// Where machines are on their own disk, which here is the same one.
fn other(machines: &Path) -> PathBuf {
    machines.with_file_name("other")
}

/// The folder in which `what` is done, beside which a volume may be.
fn made_for(what: &str) -> (tempfile::TempDir, PathBuf) {
    let machines = machines();
    if !what.starts_with("volume") {
        let place = machines.path().to_owned();
        return (machines, place);
    }
    let all = tempfile::tempdir().unwrap();
    let place = all.path().join("snapshots");
    fs::rename(machines.path(), &place).unwrap();
    let files = files_of(what, &place);
    fs::create_dir(files.parent().unwrap()).unwrap();
    fs::rename(place.join(THE_MACHINE).join(ROOT), files).unwrap();
    if what == "volume, its first" {
        fs::remove_dir_all(place.join(THE_MACHINE)).unwrap();
    }
    (all, place)
}

fn how(stop: &dyn Fn() -> bool) -> How<'_> {
    How {
        whose: &|id| id,
        stop,
        count: &|_| (),
        devices: Devices::LeftOut,
        most_names: copy::MOST_NAMES,
    }
}

fn fill(beside: &Beside, from: &Path, stop: &dyn Fn() -> bool) -> io::Result<()> {
    let from = copy::folder(from)?;
    copy::counted(from.as_fd(), &beside.root(), &how(stop))
}

fn filled(machines: &Path, from: &Path) -> io::Result<Beside> {
    let beside = Beside::new(machines)?;
    let stop = || {
        step();
        false
    };
    fill(&beside, from, &stop)?;
    Ok(beside)
}

/// What the agent does, by what it is called below.
fn work(what: &str, machines: &Path) -> io::Result<()> {
    let machine = machines.join(THE_MACHINE);
    let files = files_of(what, machines);
    let then = folder(&machine, "then").join(ROOT);
    let kept = Taken::new("kept", 2, Owner::Machine);
    match what {
        "volume, take" | "volume, its first" => {
            filled(machines, &files)?.become_snapshot(&machine, &kept, &|| false)
        }
        "volume, back" => filled(machines, &then)?.become_files(&files, &machine, None),
        "volume, back, and keep" => {
            filled(machines, &then)?.become_files(&files, &machine, Some(&kept))
        }
        "volume, forget" => {
            step();
            delete(machines, &machine, "then")
        }
        "take" => {
            filled(machines, &machine.join(ROOT))?.become_snapshot(&machine, &kept, &|| false)
        }
        "back" => filled(machines, &then)?.become_files_of(&machine, None),
        "back, and keep" => filled(machines, &then)?.become_files_of(&machine, Some(&kept)),
        "copy" => {
            let beside = filled(machines, &then)?;
            write(&beside.path().join("machine.json"), &"second")?;
            step();
            beside.become_machine(&machines.join("second"), &|| false)
        }
        "move" => {
            let gone = Arc::default();
            let mut asker = Asker {
                tell: &mut |_| (),
                gone: &gone,
                room: None,
            };
            let stop = || {
                step();
                false
            };
            let aside = bring_over(&machine, &other(machines), 1, &mut asker, &stop)?;
            step();
            fs::remove_dir_all(aside)
        }
        "recover both" => {
            let new = other(machines);
            let left = [
                recover(machines)?,
                recover(&new)?,
                moved(machines, Some(&new))?,
            ];
            for left in left.concat() {
                step();
                fs::remove_dir_all(left)?;
            }
            Ok(())
        }
        "recover" => {
            for left in recover(machines)? {
                step();
                fs::remove_dir_all(left)?;
            }
            Ok(())
        }
        other => unreachable!("{other}"),
    }
}

/// The agent, in a process of its own that ends after some steps. Not a test by itself.
#[test]
fn an_agent_that_ends() {
    let Ok(machines) = std::env::var("HIDECORE_TEST_MACHINES") else {
        return;
    };
    work(
        &std::env::var("HIDECORE_TEST_WORK").unwrap(),
        machines.as_ref(),
    )
    .unwrap();
}

/// Has the agent do it, and end after `steps`. Whether it came to its end before.
fn ends_after(steps: u32, what: &str, machines: &Path) -> bool {
    let mut agent = Command::new(std::env::current_exe().unwrap());
    agent
        .args(["--exact", "snapshots::tests::an_agent_that_ends"])
        .env("HIDECORE_TEST_MACHINES", machines)
        .env("HIDECORE_TEST_WORK", what)
        .env(STEPS, steps.to_string());
    let output = agent.output().unwrap();
    match (output.status.code(), output.status.signal()) {
        (Some(0), _) => true,
        (_, Some(signal)) if signal == Signal::KILL.as_raw() => false,
        _ => panic!("{what}, {steps} steps: {output:?}"),
    }
}

/// Looks at everything once the agent has started again.
fn check(what: &str, machines: &Path, came_to_its_end: bool) {
    let machine = machines.join(THE_MACHINE);
    let now = time_of(&files_of(what, machines));
    let what = what.strip_prefix("volume, ").unwrap_or(what);
    let names: Vec<_> = list(&machine)
        .into_iter()
        .map(|taken| {
            let name = taken.snapshot.name;
            let time = time_of(&folder(&machine, &name).join(ROOT));
            (name, time, taken.owner)
        })
        .collect();
    let has =
        |name: &str, time: &str, owner| names.contains(&(name.to_owned(), time.to_owned(), owner));
    let then = has("then", "then", Owner::Host);
    match what {
        "its first" => assert!(!then),
        "forget" => assert!(!(then && came_to_its_end)),
        _ => assert!(then, "{names:?}"),
    }
    let kept = has("kept", "now", Owner::Machine);
    assert_eq!(names.len(), usize::from(then) + usize::from(kept));
    match what {
        "back" => assert!(!kept),
        // Never one without the other.
        "back, and keep" => assert_eq!(kept, now == "then"),
        _ => assert_eq!(now, "now"),
    }
    if came_to_its_end {
        let keeps = ["take", "its first", "back, and keep"];
        assert_eq!(kept, keeps.contains(&what));
        assert_eq!(now == "then", what.starts_with("back"));
    }
    let mut all: Vec<_> = fs::read_dir(machines)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    all.sort();
    let second = machines.join("second");
    if second.exists() {
        assert_eq!((what, &*time_of(&second.join(ROOT))), ("copy", "then"));
        assert!(second.join("machine.json").is_file());
        assert_eq!(all, ["second", THE_MACHINE]);
    } else {
        assert!(!(came_to_its_end && what == "copy"));
        // Without a snapshot there is no folder for a volume, or an empty one.
        all.retain(|name| name != THE_MACHINE || !names.is_empty());
        let expected = names.first().map(|_| THE_MACHINE);
        assert_eq!(all, expected.as_slice(), "{what}");
    }
}

#[test]
fn whatever_ends_the_agent_leaves_all_of_it_whole() {
    for what in [
        "take",
        "back",
        "back, and keep",
        "copy",
        "volume, its first",
        "volume, take",
        "volume, back",
        "volume, back, and keep",
        "volume, forget",
    ] {
        for steps in 0.. {
            let mut over = false;
            // The next one may end, too, before it has seen to what the first left.
            for more in 0.. {
                let (_all, machines) = made_for(what);
                over = ends_after(steps, what, &machines);
                let recovered = ends_after(more, "recover", &machines);
                assert!(ends_after(u32::MAX, "recover", &machines));
                check(what, &machines, over);
                if recovered {
                    break;
                }
            }
            if over {
                // Every file, and what comes after.
                assert!(
                    steps > 10 || what == "volume, forget" && steps > 2,
                    "{what}: {steps} steps"
                );
                break;
            }
        }
    }
}

#[test]
fn a_machine_that_moves_is_whole_on_one_disk_or_the_other() {
    let mut ended_between = 0;
    for steps in 0.. {
        let mut over = false;
        for more in 0.. {
            let all = tempfile::tempdir().unwrap();
            let old = all.path().join("machines");
            fs::rename(machines().path(), &old).unwrap();
            let new = other(&old);
            fs::create_dir(&new).unwrap();
            over = ends_after(steps, "move", &old);
            let [was, is] = [&old, &new].map(|disk| disk.join(THE_MACHINE).exists());
            // Never one that could be started and is not the one that counts.
            assert!(!(was && is), "after {steps} steps");
            if !was && !is {
                ended_between += 1;
                assert!(moved(&old, None).unwrap().is_empty());
                assert!(recover(&old).unwrap().is_empty());
            }
            let recovered = ends_after(more, "recover both", &old);
            assert!(ends_after(u32::MAX, "recover both", &old));

            let names = |folder: &Path| {
                let all = fs::read_dir(folder).unwrap();
                all.map(|entry| entry.unwrap().file_name())
                    .collect::<Vec<_>>()
            };
            let mut there = [names(&old), names(&new)].concat();
            assert_eq!(there.pop().unwrap(), THE_MACHINE);
            assert!(there.is_empty(), "once, and nothing else: {there:?}");
            assert_eq!(new.join(THE_MACHINE).exists(), is);
            let machine = if is { &new } else { &old }.join(THE_MACHINE);
            assert_eq!(time_of(&machine.join(ROOT)), "now");
            let taken = list(&machine);
            assert_eq!((taken.len(), taken[0].owner), (1, Owner::Host));
            assert_eq!(time_of(&folder(&machine, "then").join(ROOT)), "then");
            if recovered {
                break;
            }
        }
        if over {
            assert!(steps > 20, "{steps} steps");
            break;
        }
    }
    assert!(ended_between > 0);
}

#[test]
fn one_that_is_given_up_leaves_nothing() {
    let machines = machines();
    let machine = machines.path().join(THE_MACHINE);
    let beside = Beside::new(machines.path()).unwrap();
    let from = machine.join(ROOT);
    let refused = fill(&beside, &from, &|| true).unwrap_err();
    assert_eq!(refused.to_string(), "stopped");
    let place = beside.path().to_owned();
    drop(beside);
    let deadline = Instant::now() + Duration::from_secs(20);
    while place.exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    check("take", machines.path(), false);
}

#[test]
fn what_is_given_up_once_it_is_copied_is_not_there_either() {
    let machines = machines();
    let machine = machines.path().join(THE_MACHINE);
    let kept = Taken::new("kept", 2, Owner::Machine);
    let copied = || filled(machines.path(), &machine.join(ROOT)).unwrap();
    let snapshot = copied().become_snapshot(&machine, &kept, &|| true);
    assert_eq!(snapshot.unwrap_err().to_string(), "stopped");
    assert!(!folder(&machine, "kept").exists());
    let second = machines.path().join("second");
    assert!(copied().become_machine(&second, &|| true).is_err());
    assert!(!second.exists());
}

#[test]
fn a_snapshot_never_takes_the_place_of_another() {
    let machines = machines();
    let machine = machines.path().join(THE_MACHINE);
    let beside = filled(machines.path(), &machine.join(ROOT)).unwrap();
    let again = beside.become_snapshot(&machine, &Taken::new("then", 2, Owner::Machine), &|| false);
    assert_eq!(again.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(time_of(&folder(&machine, "then").join(ROOT)), "then");
}

#[test]
fn what_was_to_be_kept_is_not_deleted_where_it_cannot_be_put() {
    let machines = machines();
    let machine = machines.path().join(THE_MACHINE);
    let beside = filled(machines.path(), &folder(&machine, "then").join(ROOT)).unwrap();
    let place = beside.path().to_owned();
    // Something has the name meanwhile.
    fs::create_dir(folder(&machine, "kept")).unwrap();
    let kept = Taken::new("kept", 2, Owner::Machine);
    assert!(beside.become_files_of(&machine, Some(&kept)).is_err());
    assert_eq!(time_of(&machine.join(ROOT)), "then");
    for _ in 0..2 {
        assert!(recover(machines.path()).unwrap().is_empty());
        assert_eq!(time_of(&place.join(ROOT)), "now");
    }
    // It has its place as soon as that is free.
    fs::remove_dir(folder(&machine, "kept")).unwrap();
    assert!(recover(machines.path()).unwrap().is_empty());
    check("back, and keep", machines.path(), true);
}

#[test]
fn the_oldest_is_first_and_what_is_broken_is_left_out() {
    let machines = machines();
    let machine = machines.path().join(THE_MACHINE);
    for (name, at) in [("b", 5), ("a", 5), ("c", 1)] {
        let mut taken = Taken::new(name, 0, Owner::Machine);
        taken.snapshot.at = at;
        fs::create_dir(folder(&machine, name)).unwrap();
        write(&folder(&machine, name).join(ABOUT), &taken).unwrap();
    }
    fs::create_dir(folder(&machine, "broken")).unwrap();
    // One that is not where it says.
    fs::rename(folder(&machine, "c"), folder(&machine, "d")).unwrap();
    let names: Vec<_> = list(&machine)
        .into_iter()
        .map(|one| one.snapshot.name)
        .collect();
    assert_eq!(names, ["a", "b", "then"]);
    assert!(list(&machines.path().join("none")).is_empty());
}
