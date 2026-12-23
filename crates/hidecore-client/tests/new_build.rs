//! Building a folder, building it again, and clearing the cache, on a real Docker engine:
//! `cargo test -p hidecore-client -- --ignored`, as root on Linux.
#![cfg(target_os = "linux")]

use std::fs;
use std::io;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use hidecore_client::builds::{Build, BuildState};
use hidecore_client::docker::Engine;
use hidecore_client::live::{Live, Snapshot};
use hidecore_client::new_build::{self, NewBuild};
use hidecore_client::testing::{Daemon, FakeDaemon};
use hidecore_client::work::{self, News, Part, Worker};
use hidecore_core::model::EngineState;

/// Small, and not on Docker Hub, which limits how much an address may pull.
const BUSYBOX: &str = "public.ecr.aws/docker/library/busybox:stable";

/// Runs a job to its end, or stops it at the first news that `stop` is for: all that it
/// said, how much of it was done, and how it ended.
fn run_until(
    stop: impl Fn(&News) -> bool,
    job: impl FnOnce(&Worker) -> io::Result<()> + Send + 'static,
) -> (Vec<String>, Vec<Part>, io::Result<()>) {
    let (tell, told) = mpsc::channel();
    let working = work::begin(job, move |news| {
        let _ = tell.send(news);
    });
    let (mut said, mut parts) = (Vec::new(), Vec::new());
    loop {
        let news = told.recv_timeout(Duration::from_secs(60)).expect("it ends");
        if stop(&news) {
            working.stop();
        }
        match news {
            News::Lines(new) => said.extend(new.into_iter().map(|line| line.text)),
            News::Part(part) => parts.push(part),
            News::Step(step) => said.push(step),
            News::Ended(result) => return (said, parts, result),
        }
    }
}

fn build(docker: &Daemon, new: &NewBuild) -> (Vec<String>, Vec<Part>, io::Result<()>) {
    let (socket, new) = (docker.socket(), new.clone());
    run_until(
        |_| false,
        move |worker| new_build::build(&socket, &new, worker),
    )
}

/// The builds, once there are as many and all are over.
fn builds(live: &Live, count: usize) -> Vec<Build> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let now: Snapshot = live.snapshot();
        let is_over = |build: &Build| build.state != BuildState::Running;
        if now.builds.len() == count && now.builds.iter().all(is_over) {
            return now.builds.to_vec();
        }
        assert!(Instant::now() < deadline, "{:?}", now.builds);
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn folder(dockerfile: &str) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("api.Dockerfile"), dockerfile).unwrap();
    fs::write(folder.path().join("file"), "hello").unwrap();
    folder
}

fn asked(folder: &Path) -> NewBuild {
    NewBuild {
        folder: folder.into(),
        file: Some("api.Dockerfile".into()),
        names: vec!["shop:1".into()],
        arguments: [("API_TOKEN".into(), "s3cr3t-value".into())].into(),
        ..NewBuild::default()
    }
}

#[test]
#[ignore = "starts a Docker engine"]
fn a_folder_is_built_and_built_again() {
    let docker = Daemon::start(&[]);
    let engine = Engine::connect(&docker.socket()).unwrap();
    let daemon = FakeDaemon::start(&docker, EngineState::Running);
    let live = Live::start(daemon.sockets(), || {});
    let id = |name: &str| docker.docker(&["inspect", name, "--format", "{{.Id}}"]);

    let one = folder(
        "FROM scratch AS base\nCOPY file /a\nFROM scratch\nARG API_TOKEN\nARG WHERE=/b\n\
         LABEL where=$WHERE\nCOPY --from=base /a $WHERE\nCOPY file /$API_TOKEN\n",
    );
    let mut new = asked(one.path());
    new.arguments.insert("WHERE".into(), "/there".into());
    new.labels.insert("com.example.a".into(), "b c".into());
    let (said, parts, result) = build(&docker, &new);
    result.unwrap();
    let all = said.join("\n");
    assert!(
        all.contains("COPY file /•••") && !all.contains("s3cr3t"),
        "{all}"
    );
    // What is no secret can be read.
    assert!(all.contains("COPY --from=base /a /there"), "{all}");
    assert_eq!(parts.last(), Some(&Part::Items { done: 3, total: 3 }));
    let labels = "{{index .Config.Labels \"com.example.a\"}} {{.Config.Labels.where}}";
    let labels = docker.docker(&["inspect", "shop:1", "--format", labels]);
    assert_eq!(labels, "b c /there");

    // From the history, with all that it was given.
    let first = builds(&live, 1).remove(0);
    assert!(first.made.contains(&id("shop:1")), "{:?}", first.made);
    let again = NewBuild::again(&first).unwrap();
    assert!(again.arguments == new.arguments && again.names == new.names);
    fs::write(one.path().join("file"), "another").unwrap();
    let before = id("shop:1");
    build(&docker, &again).2.unwrap();
    assert_ne!(id("shop:1"), before);
    assert_eq!(builds(&live, 2)[0].arguments["WHERE"], "/there");

    // Both processors in one image.
    let mut both = new.clone();
    both.names = vec!["both:1".into()];
    both.platforms = ["linux/amd64", "linux/arm64"].map(str::to_owned).into();
    build(&docker, &both).2.unwrap();
    assert_eq!(
        builds(&live, 3)[0].platforms.as_deref(),
        Some("linux/amd64,linux/arm64")
    );

    // What fails does not say what it was given either.
    let bad = folder("FROM scratch\nARG API_TOKEN\nCOPY $API_TOKEN /x\n");
    let (said, _, result) = build(&docker, &asked(bad.path()));
    let error = result.unwrap_err().to_string();
    assert!(
        error.contains("•••") && error.contains("not found"),
        "{error}"
    );
    assert!(!error.contains("s3cr3t") && !said.join("\n").contains("s3cr3t"));
    assert!(!error.contains("failed to solve"), "{error}");
    match &builds(&live, 4)[0].state {
        BuildState::Failed(why) => assert!(!why.contains("s3cr3t"), "{why}"),
        other => panic!("{other:?}"),
    }

    let cache = new_build::cache(&engine).unwrap();
    assert!(cache.size > 0 && cache.own <= cache.size, "{cache:?}");
    let clear = move |worker: &Worker| new_build::clear_cache(&engine, worker);
    let (said, _, result) = run_until(|_| false, clear);
    result.unwrap();
    assert!(said[0].starts_with("Cleared "), "{said:?}");
    let engine = Engine::connect(&docker.socket()).unwrap();
    assert_eq!(new_build::cache(&engine).unwrap().size, 0);
    // The images stay.
    id("shop:1");
}

#[test]
#[ignore = "starts a Docker engine"]
fn a_build_that_is_stopped_ends() {
    let docker = Daemon::start(&[]);
    docker.have(BUSYBOX);
    let daemon = FakeDaemon::start(&docker, EngineState::Running);
    let live = Live::start(daemon.sockets(), || {});
    let slow = folder(&format!("FROM {BUSYBOX}\nRUN echo begun; sleep 1000\n"));
    let mut new = asked(slow.path());
    new.network = Some("none".into());
    let socket = docker.socket();
    let begun = |news: &News| match news {
        News::Lines(lines) => lines.iter().any(|line| line.text.ends_with(" begun")),
        _ => false,
    };
    let (_, _, result) = run_until(begun, move |worker| new_build::build(&socket, &new, worker));
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    // It does not go on in the engine.
    assert_eq!(builds(&live, 1)[0].state, BuildState::Cancelled);
    assert_eq!(docker.docker(&["images", "--quiet", "shop"]), "");
}
