//! Making, duplicating, exporting and importing volumes on a real Docker engine:
//! `cargo test -p hidecore-client -- --ignored`, as root on Linux.
#![cfg(target_os = "linux")]

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use hidecore_client::docker::Engine;
use hidecore_client::testing::{Daemon, FakeDaemon};
use hidecore_client::volumes::{self, Care};
use hidecore_client::work::{self, News, Worker};
use hidecore_core::model::EngineState;

const BUSYBOX: &str = "public.ecr.aws/docker/library/busybox:stable";

#[derive(Debug, PartialEq)]
enum Heard {
    Step(String),
    Part,
    Line(String),
}

/// Runs a job to its end, and stops it at the first news for which `stops` says so.
fn run(
    daemon: &FakeDaemon,
    stops: impl Fn(&Heard) -> bool,
    job: impl FnOnce(&Engine, &Path, &Worker) -> io::Result<()> + Send + 'static,
) -> (Vec<Heard>, io::Result<()>) {
    let (tell, told) = mpsc::channel();
    let sockets = daemon.sockets();
    let working = work::begin(
        move |worker| job(&Engine::connect(&sockets.docker)?, &sockets.control, worker),
        move |news| {
            let _ = tell.send(news);
        },
    );
    let mut all = Vec::new();
    loop {
        let heard = match told
            .recv_timeout(Duration::from_secs(120))
            .expect("it ends")
        {
            News::Step(step) => vec![Heard::Step(step)],
            News::Part(_) => vec![Heard::Part],
            News::Lines(lines) => {
                let lines = lines.into_iter().map(|line| Heard::Line(line.text));
                lines.collect()
            }
            News::Ended(result) => return (all, result),
        };
        if heard.iter().any(&stops) {
            working.stop();
        }
        all.extend(heard);
    }
}

fn whole(
    daemon: &FakeDaemon,
    job: impl FnOnce(&Engine, &Path, &Worker) -> io::Result<()> + Send + 'static,
) -> io::Result<()> {
    run(daemon, |_| false, job).1
}

fn steps(heard: &[Heard]) -> Vec<&str> {
    let steps = heard.iter().filter_map(|heard| match heard {
        Heard::Step(step) => Some(step.as_str()),
        _ => None,
    });
    steps.collect()
}

/// What a copy has to keep.
fn fill(root: &Path) {
    fs::create_dir(root.join("folder")).unwrap();
    fs::write(root.join("folder/file"), "inside").unwrap();
    std::os::unix::fs::chown(root.join("folder/file"), Some(1234), Some(4321)).unwrap();
    fs::set_permissions(root.join("folder"), fs::Permissions::from_mode(0o2750)).unwrap();
    symlink("/etc/passwd", root.join("link")).unwrap();
    fs::write(root.join("name with space"), [7; 100_000]).unwrap();
    // Holes, which must not become bytes.
    let sparse = fs::File::create(root.join("sparse")).unwrap();
    (&sparse).write_all(b"start").unwrap();
    sparse.set_len(1 << 30).unwrap();
}

fn check(root: &Path) {
    let file = fs::metadata(root.join("folder/file")).unwrap();
    assert_eq!((file.uid(), file.gid()), (1234, 4321));
    let folder = fs::metadata(root.join("folder")).unwrap();
    assert_eq!(folder.mode() & 0o7777, 0o2750);
    assert_eq!(fs::read(root.join("folder/file")).unwrap(), b"inside");
    let link = fs::read_link(root.join("link")).unwrap();
    assert_eq!(link, PathBuf::from("/etc/passwd"));
    assert_eq!(
        fs::read(root.join("name with space")).unwrap(),
        [7; 100_000]
    );
    let sparse = fs::metadata(root.join("sparse")).unwrap();
    assert_eq!(sparse.len(), 1 << 30);
    assert!(sparse.blocks() * 512 < 1 << 20, "{}", sparse.blocks());
}

fn files(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<_> = names.collect();
    names.sort();
    names
}

#[test]
#[ignore = "starts a Docker engine"]
fn a_volume_goes_to_a_copy_and_to_files_and_back() {
    let docker = Daemon::start(&[]);
    let daemon = FakeDaemon::start(&docker, EngineState::Running);
    let engine = Engine::connect(&docker.socket()).unwrap();
    let folder = tempfile::tempdir().unwrap();

    assert_eq!(volumes::create(&engine, "data").unwrap(), "data");
    let again = volumes::create(&engine, "data").unwrap_err().to_string();
    assert!(again.contains("named data already"), "{again}");
    assert!(volumes::create(&engine, "a/b").is_err());
    docker.docker(&["volume", "rm", "data"]);
    let labels = [
        "--label",
        "com.docker.compose.project=shop",
        "--label",
        "a=b",
    ];
    docker.docker(&[&["volume", "create"], &labels[..], &["data"]].concat());
    fill(&docker.files("data"));

    whole(&daemon, |engine, control, worker| {
        volumes::duplicate(engine, control, "data", "copy", Care::Unused, worker)
    })
    .unwrap();
    check(&docker.files("copy"));
    let labels = docker.docker(&["volume", "inspect", "copy", "--format", "{{json .Labels}}"]);
    assert_eq!(labels, r#"{"a":"b"}"#);

    // Never over one that is there, empty or not.
    docker.docker(&["volume", "create", "empty"]);
    for name in ["copy", "empty"] {
        let result = whole(&daemon, move |engine, control, worker| {
            volumes::duplicate(engine, control, "data", name, Care::Unused, worker)
        });
        assert!(result.unwrap_err().to_string().contains("already"));
    }
    check(&docker.files("copy"));

    for (name, gzip) in [("data.tar", false), ("data.tar.gz", true)] {
        let file = folder.path().join(name);
        let to = file.clone();
        let (heard, result) = run(
            &daemon,
            |_| false,
            move |engine, control, worker| {
                volumes::export(engine, control, "data", &to, gzip, Care::Unused, worker)
            },
        );
        result.unwrap();
        let said = Heard::Line(format!("Saved {}", file.display()));
        assert_eq!(heard.last(), Some(&said));
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
        // Others read it too.
        let list = Command::new("tar").arg("tf").arg(&file).output().unwrap();
        let list = String::from_utf8(list.stdout).unwrap();
        assert!(list.contains("./folder/file"), "{list}");
        whole(&daemon, move |engine, control, worker| {
            volumes::import(engine, control, &file, "back", worker)
        })
        .unwrap();
        check(&docker.files("back"));
        docker.docker(&["volume", "rm", "back"]);
    }
    let packed = |name: &str| fs::metadata(folder.path().join(name)).unwrap().len();
    assert!(packed("data.tar.gz") < 20_000 && packed("data.tar") > 100_000);
    assert_eq!(files(folder.path()), ["data.tar", "data.tar.gz"]);

    // What is no whole tar makes no volume.
    let tar = fs::read(folder.path().join("data.tar")).unwrap();
    for bytes in [&b"no tar at all, but some text"[..], &tar[..60_000]] {
        let broken = folder.path().join("broken");
        fs::write(&broken, bytes).unwrap();
        let result = whole(&daemon, move |engine, control, worker| {
            volumes::import(engine, control, &broken, "broken", worker)
        });
        let error = result.unwrap_err().to_string();
        assert!(error.contains("writing it failed (2): tar:"), "{error}");
    }
    let gone = whole(&daemon, |engine, control, worker| {
        volumes::duplicate(engine, control, "gone", "other", Care::Unused, worker)
    });
    assert!(gone.unwrap_err().to_string().contains("no such volume"));
    assert_eq!(docker.volumes(), ["copy", "data", "empty"]);
    assert_eq!(docker.docker(&["ps", "-aq"]), "");
}

#[test]
#[ignore = "starts a Docker engine"]
fn containers_that_write_stand_still_and_go_on() {
    let docker = Daemon::start(&[]);
    let daemon = FakeDaemon::start(&docker, EngineState::Running);
    let folder = tempfile::tempdir().unwrap();
    docker.have(BUSYBOX);
    let run_one = |name: &str, args: &[&str], mount: &str| {
        let base = ["run", "-d", "--network=none", "--name", name, "-v", mount];
        let script = "trap exit TERM; while :; do date >> /data/log; sleep 0.01; done";
        docker.docker(&[&base[..], args, &[BUSYBOX, "sh", "-c", script]].concat());
    };
    run_one("db", &[], "data:/data");
    run_one("web", &[], "data:/data");
    // It only reads, so nobody has to wait for it.
    let base = ["run", "-d", "--network=none", "--name", "looks", "-v"];
    docker.docker(&[&base[..], &["data:/data:ro", BUSYBOX, "sleep", "1000"]].concat());
    let states = || docker.docker(&["ps", "-a", "--format", "{{.Names}} {{.State}}"]);
    let all_run = "looks running\nweb running\ndb running";

    let duplicate = |to: &'static str, care| {
        run(
            &daemon,
            |_| false,
            move |engine, control, worker| {
                volumes::duplicate(engine, control, "data", to, care, worker)
            },
        )
    };
    let error = duplicate("copy", Care::Unused).1.unwrap_err().to_string();
    assert!(error.contains("web, db may write to it now"), "{error}");

    let (heard, result) = duplicate("paused", Care::Pause);
    result.unwrap();
    let steps = steps(&heard);
    assert_eq!(
        steps,
        [
            "Pausing web",
            "Pausing db",
            "Copying data",
            "Resuming db",
            "Resuming web"
        ]
    );
    assert_eq!(states(), all_run);

    let (heard, result) = duplicate("stopped", Care::Stop);
    result.unwrap();
    assert!(heard.contains(&Heard::Step("Stopping db".into())));
    assert_eq!(states(), all_run);

    duplicate("as-it-is", Care::AsIs).1.unwrap();
    for copy in ["paused", "stopped", "as-it-is"] {
        assert!(docker.files(copy).join("log").exists(), "{copy}");
    }

    // Stopped while it reads, nothing is left, and the containers go on.
    let large = docker.files("data").join("large");
    let mut random = fs::File::open("/dev/urandom").unwrap();
    let mut large = fs::File::create(large).unwrap();
    io::copy(&mut io::Read::take(&mut random, 300_000_000), &mut large).unwrap();
    let to = folder.path().join("data.tar");
    fs::write(&to, "the one before").unwrap();
    let file = to.clone();
    let (heard, result) = run(
        &daemon,
        |heard| *heard == Heard::Part,
        move |engine, control, worker| {
            volumes::export(engine, control, "data", &file, false, Care::Pause, worker)
        },
    );
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert!(heard.contains(&Heard::Step("Resuming db".into())));
    assert_eq!(files(folder.path()), ["data.tar"]);
    assert_eq!(fs::read(&to).unwrap(), b"the one before");
    let (_, result) = run(
        &daemon,
        |heard| *heard == Heard::Part,
        |engine, control, worker| {
            volumes::duplicate(engine, control, "data", "half", Care::Stop, worker)
        },
    );
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert_eq!(states(), all_run);

    // One that goes when it stops is not stopped.
    run_one("once", &["--rm"], "data:/data");
    let error = duplicate("half", Care::Stop).1.unwrap_err().to_string();
    assert!(
        error.contains("Docker deletes once when it stops"),
        "{error}"
    );
    assert!(states().starts_with("once running\nlooks running"));
    assert_eq!(docker.volumes(), ["as-it-is", "data", "paused", "stopped"]);
}
