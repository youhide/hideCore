//! Snapshots of volumes on a real Docker engine, by the guest's agent on this machine:
//! `cargo test -p hidecore-client -- --ignored`, as root on Linux.
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use hidecore_client::testing::Daemon;
use hidecore_core::machine::Progress;
use hidecore_core::volumes::{HELD, KeptVolume, Quiet, SnapshotJob, TOO_LONG, VolumeNow};
use hidecore_guest::snapshots::Asker;
use hidecore_guest::volumes::kept::{Volumes, has_stopped, recover};

const BUSYBOX: &str = "public.ecr.aws/docker/library/busybox:stable";

/// The agent, as far as volumes go.
struct Agent<'a> {
    docker: &'a Daemon,
    volumes: Volumes,
    gone: Arc<AtomicBool>,
    runtime: tokio::runtime::Runtime,
}

impl<'a> Agent<'a> {
    fn new(docker: &'a Daemon) -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        Self {
            docker,
            volumes: Volumes::default(),
            gone: Arc::default(),
            runtime: runtime.unwrap(),
        }
    }

    /// Has it do something on a thread that may wait, while the runtime runs, as in the guest.
    fn on<T: Send>(&self, work: impl FnOnce() -> T + Send) -> T {
        let handle = self.runtime.handle().clone();
        thread::scope(|scope| {
            let (over, is_over) = tokio::sync::oneshot::channel::<()>();
            let working = scope.spawn(move || {
                let _inside = handle.enter();
                let done = work();
                drop(over);
                done
            });
            let _ = self.runtime.block_on(is_over);
            working.join().unwrap()
        })
    }

    /// Returns the steps, too. `told` hears each before it is taken.
    fn work_and(
        &self,
        job: &SnapshotJob,
        told: impl Fn(&str) + Sync,
    ) -> (Vec<String>, io::Result<()>) {
        self.gone.store(false, Ordering::SeqCst);
        self.on(|| {
            let mut steps = Vec::new();
            let mut tell = |progress| {
                if let Progress::Step { text } = progress {
                    told(&text);
                    steps.push(text);
                }
            };
            let mut asker = Asker {
                tell: &mut tell,
                gone: &self.gone,
                room: None,
            };
            let went = self.volumes.work(&self.docker.places(), job, &mut asker);
            (steps, went)
        })
    }

    fn work(&self, job: &SnapshotJob) -> io::Result<()> {
        self.work_and(job, |_| ()).1
    }

    fn take(&self, volume: &str, snapshot: &str, quiet: Quiet) -> io::Result<()> {
        self.work(&take(volume, snapshot, quiet))
    }

    fn back(&self, volume: &str, snapshot: &str, keep: Option<&str>) -> io::Result<()> {
        self.work(&back(volume, snapshot, keep))
    }

    fn copy(&self, volume: &str, from: Option<&str>, to: &str) -> io::Result<()> {
        self.work(&copy(volume, from, to, Quiet::Short))
    }

    fn all(&self) -> Vec<KeptVolume> {
        self.on(|| self.volumes.all(&self.docker.places()).unwrap())
    }

    fn sizes(&self) -> BTreeMap<String, u64> {
        self.on(|| self.volumes.sizes(&self.docker.places()).unwrap())
    }

    fn now(&self, volume: &str) -> VolumeNow {
        self.on(|| self.volumes.now(&self.docker.places(), volume).unwrap())
    }

    fn names(&self, volume: &str) -> Vec<String> {
        let all = self.now(volume).snapshots.into_iter();
        // Two of the same second have no order.
        let mut names: Vec<_> = all.map(|one| one.snapshot.name).collect();
        names.sort();
        names
    }

    fn states(&self) -> String {
        let format = ["ps", "-a", "--format", "{{.Names}} {{.State}}"];
        self.docker.docker(&format)
    }

    fn is_noted(&self) -> bool {
        has_stopped(&self.docker.places().snapshots)
    }

    /// What is begun or left half way, once what is deleted is gone.
    fn check_nothing_is_left(&self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        let is_left = || {
            let places = self.docker.places();
            let folders = fs::read_dir(places.snapshots).into_iter().flatten();
            let mut names = folders.map(|one| one.unwrap().file_name().into_string().unwrap());
            let filling = fs::read_dir(places.filling).into_iter().flatten();
            names.any(|name| name.starts_with('.')) || filling.count() > 0
        };
        while is_left() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!self.is_noted());
    }
}

fn take(volume: &str, snapshot: &str, quiet: Quiet) -> SnapshotJob {
    SnapshotJob::Take {
        volume: volume.into(),
        snapshot: snapshot.into(),
        quiet,
    }
}

fn back(volume: &str, snapshot: &str, keep: Option<&str>) -> SnapshotJob {
    SnapshotJob::Back {
        volume: volume.into(),
        snapshot: snapshot.into(),
        keep: keep.map(str::to_owned),
    }
}

fn copy(volume: &str, from: Option<&str>, to: &str, quiet: Quiet) -> SnapshotJob {
    SnapshotJob::Copy {
        volume: volume.into(),
        from: from.map(str::to_owned),
        to: to.into(),
        quiet,
    }
}

fn read(file: impl AsRef<Path>) -> String {
    fs::read_to_string(file).unwrap()
}

/// Docker's own size of the first is 1 GiB.
#[test]
#[ignore = "starts a Docker engine"]
fn a_volume_is_as_large_as_what_it_takes() {
    let docker = Daemon::start(&[]);
    let agent = Agent::new(&docker);
    let device = docker.files("holes").display().to_string();
    let options = ["type=none", "o=bind", &format!("device={device}")].map(str::to_owned);
    docker.docker(&["volume", "create", "holes"]);
    docker.docker(&["volume", "create", "full"]);
    let mut elsewhere = vec!["volume", "create"];
    elsewhere.extend(options.iter().flat_map(|option| ["--opt", option]));
    elsewhere.push("elsewhere");
    docker.docker(&elsewhere);
    let holes = fs::File::create(docker.files("holes").join("disk")).unwrap();
    holes.set_len(1 << 30).unwrap();
    let full = docker.files("full");
    let mut one = fs::File::create(full.join("one")).unwrap();
    one.write_all(&[7; 1 << 20]).unwrap();
    // Before that some disks have not placed it yet.
    one.sync_all().unwrap();
    fs::hard_link(full.join("one"), full.join("two")).unwrap();

    let sizes = agent.sizes();
    assert!(sizes["holes"] < 1 << 16, "{sizes:?}");
    assert!(
        (1 << 20..(1 << 20) + (1 << 16)).contains(&sizes["full"]),
        "{sizes:?}"
    );
    assert!(!sizes.contains_key("elsewhere"), "{sizes:?}");
    assert_eq!(sizes["full"], agent.now("full").size);
}

#[test]
#[ignore = "starts a Docker engine"]
fn a_volume_goes_back_also_when_it_is_gone() {
    let docker = Daemon::start(&[]);
    let agent = Agent::new(&docker);
    let project = "com.docker.compose.project=shop";
    docker.docker(&[
        "volume", "create", "--label", project, "--label", "a=b", "data",
    ]);
    let data = docker.files("data");
    fs::write(data.join("file"), "then").unwrap();
    std::os::unix::fs::chown(&data, Some(999), Some(999)).unwrap();
    let null = [
        "-m",
        "640",
        data.join("null").to_str().unwrap(),
        "c",
        "1",
        "3",
    ]
    .map(str::to_owned);
    let made = std::process::Command::new("mknod").args(null).status();
    assert!(made.unwrap().success());

    agent.take("data", "then", Quiet::Short).unwrap();
    let again = agent.take("data", "then", Quiet::Short).unwrap_err();
    assert_eq!(again.to_string(), "data has a snapshot called then already");
    let now = agent.now("data");
    let of = &now.snapshots[0].of;
    assert_eq!((Some(of.made), &of.labels), (now.made, &now.labels));
    assert_eq!((of.without_devices, of.labels["a"].as_str()), (0, "b"));
    assert!(now.size > 0 && now.size == now.snapshots[0].snapshot.size);

    // Back, and what it was until then is kept.
    fs::write(data.join("file"), "now").unwrap();
    fs::write(data.join("another"), "now").unwrap();
    agent.back("data", "then", Some("before")).unwrap();
    assert_eq!(read(data.join("file")), "then");
    assert!(!data.join("another").exists());
    assert_eq!(fs::metadata(&data).unwrap().uid(), 999);
    let null = fs::symlink_metadata(data.join("null")).unwrap();
    assert!(null.file_type().is_char_device());
    assert_eq!((null.rdev(), null.mode() & 0o7777), (0x103, 0o640));
    assert_eq!(agent.names("data"), ["before", "then"]);
    // It is the same volume still, and Docker knows it.
    assert_eq!(agent.now("data").made, now.made);
    assert_eq!(docker.volumes(), ["data"]);
    agent.back("data", "before", None).unwrap();
    assert_eq!(read(data.join("another")), "now");

    // A second one belongs to no project.
    agent.copy("data", None, "second").unwrap();
    assert_eq!(read(docker.files("second").join("file")), "now");
    agent.copy("data", Some("then"), "third").unwrap();
    assert_eq!(read(docker.files("third").join("file")), "then");
    assert_eq!(fs::metadata(docker.files("third")).unwrap().uid(), 999);
    for name in ["second", "third"] {
        let labels = docker.docker(&["volume", "inspect", name, "--format", "{{json .Labels}}"]);
        assert_eq!(labels, r#"{"a":"b"}"#);
    }
    let error = agent.copy("data", None, "third").unwrap_err().to_string();
    assert!(error.contains("a volume named third already"), "{error}");

    // The snapshots outlive it, and it comes back as it was for its project.
    docker.docker(&["volume", "rm", "data"]);
    let all = agent.all();
    assert_eq!((all.len(), all[0].is_there), (1, false));
    assert_eq!(all[0].snapshots.len(), 2);
    let gone = agent.now("data");
    assert_eq!((gone.made, gone.size), (None, 0));
    let error = agent.take("data", "more", Quiet::Short).unwrap_err();
    assert_eq!(error.to_string(), "there is no volume named data");
    thread::sleep(Duration::from_millis(1100));
    agent.back("data", "then", None).unwrap();
    assert_eq!(read(data.join("file")), "then");
    let back = agent.now("data");
    assert_eq!(back.labels["com.docker.compose.project"], "shop");
    assert_ne!(back.made, now.made, "it is another one");
    assert!(agent.all()[0].is_there);

    let forget = |name: &str| agent.on(|| agent.volumes.forget(&docker.places(), "data", name));
    forget("then").unwrap();
    assert!(forget("then").is_err());
    assert_eq!(agent.names("data"), ["before"]);
    forget("before").unwrap();
    assert!(agent.all().is_empty());
    agent.check_nothing_is_left();

    // Nothing gets out of the folder.
    for name in ["..", "../data", "a/b", ".beside-1"] {
        assert!(agent.take(name, "then", Quiet::Short).is_err(), "{name}");
        assert!(agent.take("data", name, Quiet::Short).is_err(), "{name}");
        assert!(agent.back("data", name, None).is_err(), "{name}");
        assert!(agent.copy("data", None, name).is_err(), "{name}");
        assert!(
            agent
                .on(|| agent.volumes.forget(&docker.places(), name, name))
                .is_err()
        );
    }

    // Of files that are there only now and then there is none.
    let options = ["type=tmpfs", "device=tmpfs", "o=size=1m"].map(|one| ["--opt", one]);
    docker.docker(&[&["volume", "create"][..], &options.concat(), &["memory"]].concat());
    let error = agent.take("memory", "then", Quiet::Short).unwrap_err();
    assert!(error.to_string().contains("Exporting it works"), "{error}");
    assert!(agent.now("memory").refused.is_some());
}

/// Writes a number to one file and then to another, again and again: in a copy of one moment
/// the first is never more than one ahead.
const COUNTS: &str = "trap exit TERM; n=0; while :; do n=$((n+1)); echo $n > /data/a; \
                      echo $n > /data/b; done";

fn counts(root: &Path) -> (i64, i64) {
    let number = |file: &str| read(root.join(file)).trim().parse();
    // A shell empties a file before it writes to it.
    (number("a").unwrap_or(-1), number("b").unwrap_or(-1))
}

fn check_counts(root: &Path) {
    let (a, b) = counts(root);
    assert!(a == -1 || b == -1 || a == b || a == b + 1, "{a} and {b}");
}

fn run_one(docker: &Daemon, name: &str, args: &[&str], script: &str) {
    let base = ["run", "-d", "--network=none", "--name", name];
    docker.docker(&[&base[..], args, &[BUSYBOX, "sh", "-c", script]].concat());
}

#[test]
#[ignore = "starts a Docker engine"]
fn containers_stand_still_for_a_snapshot() {
    let docker = Daemon::start(&[]);
    let agent = Agent::new(&docker);
    docker.have(BUSYBOX);
    let data = ["-v", "data:/data"];
    run_one(
        &docker,
        "db",
        &[&data[..], &["-v", "journal:/journal"]].concat(),
        COUNTS,
    );
    run_one(
        &docker,
        "web",
        &data,
        "trap exit TERM; while :; do sleep 0.1; done",
    );
    run_one(&docker, "looks", &["-v", "data:/data:ro"], "sleep 1000");
    let all_run = "looks running\nweb running\ndb running";
    let begun = |name: &str| docker.docker(&["inspect", "-f", "{{.State.StartedAt}}", name]);
    let first = begun("db");

    let now = agent.now("data");
    let db = now.containers.iter().find(|one| one.runs.container == "db");
    let db = db.unwrap();
    assert_eq!(
        (&*db.also, db.writes, db.goes),
        (&["journal".to_owned()][..], true, false)
    );
    assert_eq!(db.runs.image, BUSYBOX);
    let names: Vec<_> = now
        .containers
        .iter()
        .map(|one| &*one.runs.container)
        .collect();
    assert_eq!(names, ["db", "web", "looks"]);
    assert!(!now.containers[2].writes && now.containers[2].is_up);

    let (steps, went) = agent.work_and(&take("data", "paused", Quiet::Short), |_| ());
    went.unwrap();
    let mut steps: Vec<_> = steps.iter().map(String::as_str).collect();
    // Only where the disk does not clone, and there is memory for it.
    steps.retain(|step| *step != "Reading data");
    let expected = [
        "Pausing web",
        "Pausing db",
        "Copying data",
        "Resuming db",
        "Resuming web",
        "Writing it to the disk",
    ];
    assert_eq!(steps, expected);
    assert_eq!(
        (agent.states(), begun("db")),
        (all_run.into(), first.clone())
    );
    let snapshot = |name: &str| {
        let all = docker.places().snapshots;
        all.join("data/snapshots").join(name).join("root")
    };
    check_counts(&snapshot("paused"));

    let (steps, went) = agent.work_and(&take("data", "stopped", Quiet::Stop), |_| ());
    went.unwrap();
    assert!(steps.contains(&"Stopping db".to_owned()));
    assert_eq!(agent.states(), all_run);
    assert_ne!(begun("db"), first);
    check_counts(&snapshot("stopped"));
    agent.check_nothing_is_left();

    // Whoever comes in the middle spoils it, also one that is gone by the end.
    let comes = |step: &str| {
        if step == "Copying data" {
            let base = ["run", "--rm", "--network=none", "-v", "data:/data"];
            docker.docker(&[&base[..], &[BUSYBOX, "true"]].concat());
        }
    };
    for quiet in [Quiet::Pause, Quiet::Stop] {
        let (_, went) = agent.work_and(&take("data", "spoiled", quiet), comes);
        let error = went.unwrap_err().to_string();
        assert!(
            error.contains("began to use data during the copy"),
            "{error}"
        );
        assert_eq!(agent.states(), all_run);
    }
    // One that only reads does not.
    let (_, went) = agent.work_and(&copy("data", None, "copy", Quiet::Pause), |step| {
        if step == "Copying data" {
            let base = ["run", "--rm", "--network=none", "-v", "data:/data:ro"];
            docker.docker(&[&base[..], &[BUSYBOX, "true"]].concat());
        }
    });
    went.unwrap();
    check_counts(&docker.files("copy"));

    // Given up at any step until it is over, it leaves nothing, and all go on.
    for (quiet, at) in [
        (Quiet::Pause, "Pausing web"),
        (Quiet::Pause, "Pausing db"),
        (Quiet::Pause, "Copying data"),
        (Quiet::Pause, "Writing it to the disk"),
        (Quiet::Stop, "Stopping web"),
        (Quiet::Stop, "Stopping db"),
        (Quiet::Stop, "Copying data"),
        (Quiet::Stop, "Writing it to the disk"),
    ] {
        let (_, went) = agent.work_and(&take("data", "never", quiet), |step| {
            if step == at {
                agent.gone.store(true, Ordering::SeqCst);
            }
        });
        assert_eq!(went.unwrap_err().to_string(), "stopped", "{at}");
        assert_eq!(agent.states(), all_run, "{at}");
        assert!(!agent.is_noted(), "{at}");
    }
    for from in [None, Some("paused")] {
        let (_, went) = agent.work_and(&copy("data", from, "never", Quiet::Pause), |step| {
            if step == "Writing it to the disk" {
                agent.gone.store(true, Ordering::SeqCst);
            }
        });
        assert_eq!(went.unwrap_err().to_string(), "stopped", "{from:?}");
        assert!(!docker.volumes().contains(&"never".to_owned()), "{from:?}");
    }

    // Not longer than it may be.
    let (steps, went) = agent.work_and(&take("data", "late", Quiet::Pause), |step| {
        if step == "Copying data" {
            thread::sleep(HELD);
        }
    });
    let error = went.unwrap_err().to_string();
    assert_eq!(error, format!("data {TOO_LONG}"));
    assert_eq!(steps.last().unwrap(), "Resuming web");
    assert_eq!(agent.states(), all_run);

    // One thing at a time.
    let (_, went) = agent.work_and(&take("data", "one", Quiet::Pause), |step| {
        if step == "Copying data" {
            let error = agent.volumes.forget(&docker.places(), "data", "paused");
            assert_eq!(error.unwrap_err().kind(), io::ErrorKind::ResourceBusy);
        }
    });
    went.unwrap();
    assert_eq!(agent.names("data"), ["one", "paused", "stopped"]);

    // One that goes when it stops is not stopped, nor is any other.
    run_one(&docker, "once", &["--rm", "-v", "data:/data"], "sleep 1000");
    for job in [
        take("data", "never", Quiet::Stop),
        back("data", "paused", None),
    ] {
        let error = agent.work(&job).unwrap_err().to_string();
        assert!(
            error.contains("Docker deletes once when it stops"),
            "{error}"
        );
        assert_eq!(agent.states(), format!("once running\n{all_run}"));
    }
    agent.check_nothing_is_left();
}

#[test]
#[ignore = "starts a Docker engine"]
fn all_that_have_a_volume_are_off_while_it_goes_back() {
    let docker = Daemon::start(&[]);
    let agent = Agent::new(&docker);
    docker.have(BUSYBOX);
    // It says which files it sees, whenever it is asked.
    let looks = "trap exit TERM; while :; do cat /data/file > /tmp/seen; sleep 0.05; done";
    let sees = |name: &str| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let seen = docker.docker(&["exec", name, "cat", "/tmp/seen"]);
            if seen == "then" || Instant::now() > deadline {
                return seen;
            }
            thread::sleep(Duration::from_millis(50));
        }
    };
    docker.docker(&["volume", "create", "data"]);
    let file = docker.files("data").join("file");
    fs::write(&file, "then").unwrap();
    agent.take("data", "then", Quiet::Short).unwrap();
    fs::write(&file, "now").unwrap();

    run_one(&docker, "db", &["-v", "data:/data"], looks);
    run_one(&docker, "reads", &["-v", "data:/data:ro"], looks);
    run_one(&docker, "paused", &["-v", "data:/data"], looks);
    run_one(&docker, "off", &["-v", "data:/data"], looks);
    run_one(&docker, "other", &[], "sleep 1000");
    docker.docker(&["pause", "paused"]);
    docker.docker(&["stop", "off"]);
    let begun = docker.docker(&["inspect", "-f", "{{.State.StartedAt}}", "other"]);

    let (steps, went) = agent.work_and(&back("data", "then", Some("kept")), |_| ());
    went.unwrap();
    let after = "other running\noff exited\npaused running\nreads running\ndb running";
    assert_eq!(agent.states(), after);
    for name in ["db", "reads", "paused"] {
        assert_eq!(sees(name), "then", "{name}: {steps:?}");
    }
    let started: Vec<_> = steps
        .iter()
        .filter(|step| step.starts_with("Starting"))
        .collect();
    assert_eq!(
        started,
        ["Starting db", "Starting reads", "Starting paused"]
    );
    assert_eq!(
        docker.docker(&["inspect", "-f", "{{.State.StartedAt}}", "other"]),
        begun
    );
    let mut all = agent.now("data").snapshots.into_iter();
    let kept = all.find(|one| one.snapshot.name == "kept").unwrap();
    assert_eq!(
        (&*kept.snapshot.name, kept.of.containers.len()),
        ("kept", 4)
    );

    // Whoever starts before the exchange has the new files in the end, too.
    fs::write(&file, "now").unwrap();
    let (steps, went) = agent.work_and(&back("data", "then", None), |step| {
        if step == "Stopping db" {
            docker.docker(&["start", "off"]);
        }
    });
    went.unwrap();
    assert_eq!(sees("off"), "then", "{steps:?}");
    assert!(steps.contains(&"Starting off".to_owned()), "{steps:?}");

    // Given up before the exchange, nothing has changed.
    fs::write(&file, "now").unwrap();
    for at in [
        "Copying then",
        "Writing it to the disk",
        "Stopping paused",
        "Stopping db",
    ] {
        let (_, went) = agent.work_and(&back("data", "then", Some("never")), |step| {
            if step == at {
                agent.gone.store(true, Ordering::SeqCst);
            }
        });
        assert_eq!(went.unwrap_err().to_string(), "stopped", "{at}");
        assert_eq!(read(&file), "now");
        assert_eq!(agent.states().matches("running").count(), 5, "{at}");
        assert!(!agent.is_noted(), "{at}");
    }
    assert_eq!(agent.names("data"), ["kept", "then"]);
    agent.check_nothing_is_left();

    // The engine ends in the middle: they start with the next one.
    let (_, went) = agent.work_and(&back("data", "then", None), |step| {
        if step == "Stopping db" {
            agent.volumes.close();
        }
    });
    assert!(went.is_err());
    assert_eq!(agent.states().matches("running").count(), 1);
    assert!(agent.is_noted());
    let next = Agent::new(&docker);
    assert!(recover(&docker.places().snapshots).unwrap().len() < 2);
    let said = next.on(|| next.volumes.start_again(&docker.places()).unwrap());
    assert_eq!(said.len(), 4, "{said:?}");
    assert_eq!(next.states().matches("running").count(), 5);
    assert!(!next.is_noted());
}
