//! Compose projects, started and taken away by Docker's own `docker compose` on a real
//! engine: `cargo test -p hidecore-client -- --ignored`, as root on Linux.
#![cfg(target_os = "linux")]

use std::fs;
use std::io;
use std::sync::mpsc;
use std::time::Duration;

use hidecore_client::compose::{self, Compose};
use hidecore_client::docker::Engine;
use hidecore_client::live::Live;
use hidecore_client::model::Project;
use hidecore_client::testing::{Daemon, FakeDaemon};
use hidecore_client::work::{self, News, Worker};
use hidecore_core::model::EngineState;

/// Small, and not on Docker Hub, which limits how much an address may pull.
const BUSYBOX: &str = "public.ecr.aws/docker/library/busybox:stable";

/// Runs a job to its end: what it wrote, and how it ended.
fn work(
    job: impl FnOnce(&Worker) -> io::Result<()> + Send + 'static,
) -> (Vec<String>, io::Result<()>) {
    let (tell, told) = mpsc::channel();
    let _working = work::begin(job, move |news| {
        let _ = tell.send(news);
    });
    let mut lines = Vec::new();
    loop {
        match told.recv_timeout(Duration::from_secs(60)).expect("it ends") {
            News::Lines(new) => lines.extend(new.into_iter().map(|line| line.text)),
            News::Step(_) | News::Part(_) => {}
            News::Ended(result) => return (lines, result),
        }
    }
}

#[test]
#[ignore = "starts a Docker engine"]
fn a_project_from_its_file_to_its_end() {
    let docker = Daemon::start(&[]);
    docker.have(BUSYBOX);
    let socket = docker.socket();
    let folder = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| fs::write(folder.path().join(name), text).unwrap();
    let services = |tag: &str| {
        format!(
            "name: shop\nservices:\n  web:\n    image: web:local\n    build: .\n    \
             environment: [\"TOKEN=${{TOKEN}}\"]\n    volumes: [\"/cache\", \"db:/db\"]\n    \
             stop_grace_period: 1s\n  cache:\n    image: {BUSYBOX}\n    command: sleep {tag}\n    \
             stop_grace_period: 1s\nvolumes:\n  db:\n"
        )
    };
    write("compose.yaml", &services("1000"));
    write(
        "compose.override.yaml",
        "services: { web: { labels: { over: ridden } } }\n",
    );
    write(
        "Dockerfile",
        &format!("FROM {BUSYBOX}\nCMD [\"sleep\", \"1000\"]\n"),
    );
    write(".env", "TOKEN=hunter2\n");

    let path = folder.path().display().to_string();
    let compose = Compose::at(&path, "").unwrap();
    let found = compose.look(&socket).unwrap();
    assert_eq!(found.name, "shop");
    assert_eq!(found.services, ["cache", "web"]);
    assert!(docker.volumes().is_empty(), "looking makes nothing");
    write("wrong.yaml", "services: { web: { imagine: x } }\n");
    let wrong = Compose::at(&format!("{path}/wrong.yaml"), "").unwrap();
    let error = wrong.look(&socket).unwrap_err().to_string();
    assert!(error.contains("imagine"), "{error}");

    let up = |compose: &Compose, build: bool| {
        let (compose, socket) = (compose.clone(), docker.socket());
        work(move |worker| compose.up(&socket, build, worker))
    };
    let (said, result) = up(&compose, false);
    result.unwrap();
    assert!(
        !said.iter().any(|line| line.contains("hunter2")),
        "{said:?}"
    );
    let inspect = |what: &str, format: &str| docker.docker(&["inspect", what, "--format", format]);
    assert_eq!(inspect("shop-web-1", "{{.Config.Labels.over}}"), "ridden");

    // As the app has it, it can be started again by what Docker knows of it.
    let daemon = FakeDaemon::start(&docker, EngineState::Running);
    let (tell, changed) = mpsc::channel();
    let live = Live::start(daemon.sockets(), move || {
        let _ = tell.send(());
    });
    let snapshot = loop {
        changed.recv_timeout(Duration::from_secs(20)).unwrap();
        let snapshot = live.snapshot();
        if snapshot.loaded {
            break snapshot;
        }
    };
    let project = Project::all(&snapshot.containers).pop().unwrap();
    assert_eq!(project.files.len(), 2, "{:?}", project.files);
    let again = Compose::of(&project).unwrap();
    assert_eq!(again.look(&socket).unwrap(), found);
    let id = |name: &str| inspect(name, "{{.Id}}");
    let before = (id("shop-web-1"), id("shop-cache-1"));
    write("compose.yaml", &services("2000"));
    let pull = {
        let (again, socket) = (again.clone(), docker.socket());
        work(move |worker| again.pull(&socket, worker))
    };
    pull.1.unwrap();
    up(&again, false).1.unwrap();
    // Only what the file has otherwise is made again.
    let after = (id("shop-web-1"), id("shop-cache-1"));
    assert!(before.0 == after.0 && before.1 != after.1);
    assert_eq!(
        inspect("shop-web-1", "{{index .Config.Env 0}}"),
        "TOKEN=hunter2"
    );

    docker.docker(&["volume", "create", "mine"]);
    let volumes = compose::volumes(&project, &snapshot);
    assert_eq!(volumes.len(), 2, "{volumes:?}");
    // Also once its file is gone.
    drop(folder);
    assert!(Compose::of(&project).is_err());
    let engine = Engine::connect(&socket).unwrap();
    let (_, result) =
        work(move |worker| compose::delete(&engine, &socket, "shop", &volumes, worker));
    result.unwrap();
    assert_eq!(docker.docker(&["ps", "--all", "--quiet"]), "");
    assert_eq!(docker.volumes(), ["mine"]);
    let networks = docker.docker(&["network", "ls", "--format", "{{.Name}}"]);
    assert!(!networks.contains("shop"), "{networks}");
}
