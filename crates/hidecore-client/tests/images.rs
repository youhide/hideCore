//! Naming, saving, loading, pushing and pulling images, on a real Docker engine and
//! with a registry of its own: `cargo test -p hidecore-client -- --ignored`, as root on
//! Linux.
#![cfg(target_os = "linux")]

use std::fs;
use std::io;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use hidecore_client::docker::Engine;
use hidecore_client::images::{self, Name};
use hidecore_client::testing::Daemon;
use hidecore_client::work::{self, News, Part, Worker};

/// Not on Docker Hub, which limits how much an address may pull.
const REGISTRY: &str = "public.ecr.aws/docker/library/registry:3";

/// Runs a job to its end, or stops it at the first news that `stop` is for: what it
/// wrote, how much it said was done, and how it ended.
fn run_until(
    stop: impl Fn(&News) -> bool,
    job: impl FnOnce(&Worker) -> io::Result<()> + Send + 'static,
) -> (Vec<String>, Vec<Part>, io::Result<()>) {
    let (tell, told) = mpsc::channel();
    let working = work::begin(job, move |news| {
        let _ = tell.send(news);
    });
    let (mut lines, mut parts) = (Vec::new(), Vec::new());
    loop {
        let news = told.recv_timeout(Duration::from_secs(60)).expect("it ends");
        if stop(&news) {
            working.stop();
        }
        match news {
            News::Lines(new) => lines.extend(new.into_iter().map(|line| line.text)),
            News::Part(part) => parts.push(part),
            News::Step(_) => {}
            News::Ended(result) => return (lines, parts, result),
        }
    }
}

fn run(
    job: impl FnOnce(&Worker) -> io::Result<()> + Send + 'static,
) -> (Vec<String>, Vec<Part>, io::Result<()>) {
    run_until(|_| false, job)
}

fn is_interrupted(result: &io::Result<()>) -> bool {
    let error = result.as_ref().expect_err("it was stopped");
    error.kind() == io::ErrorKind::Interrupted
}

/// Text that no layer gets smaller by much.
fn noise(length: usize) -> String {
    let mut state = 7_u64;
    let letters = std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        char::from(b'!' + (state % 90) as u8)
    });
    letters.take(length).collect()
}

fn id(docker: &Daemon, name: &str) -> String {
    docker.docker(&["inspect", name, "--format", "{{.Id}}"])
}

/// All its names, in order.
fn tags(docker: &Daemon, id: &str) -> String {
    let tags = docker.docker(&["inspect", id, "--format", "{{join .RepoTags \" \"}}"]);
    let mut tags: Vec<_> = tags.split_whitespace().collect();
    tags.sort();
    tags.join(" ")
}

#[test]
#[ignore = "starts a Docker engine"]
fn an_image_gets_names_and_goes_through_a_file() {
    let docker = Daemon::start(&[]);
    let engine = Engine::connect(&docker.socket()).unwrap();
    docker.image("shop:1", &noise(20_000_000));
    docker.image("other:1", "another");
    let (shop, other) = (id(&docker, "shop:1"), id(&docker, "other:1"));
    let name = |text: &str| Name::parse(text).unwrap();

    images::tag(&engine, &shop, &name("ghcr.io/ana/shop")).unwrap();
    assert_eq!(tags(&docker, &shop), "ghcr.io/ana/shop:latest shop:1");
    // It takes the name from the other one, which stays.
    images::tag(&engine, &shop, &name("other:1")).unwrap();
    assert_eq!(id(&docker, "other:1"), shop);
    assert_eq!(tags(&docker, &other), "");

    let folder = tempfile::tempdir().unwrap();
    let files = || fs::read_dir(folder.path()).unwrap().count();
    let save = |names: &[&str], to: &Path| {
        let (engine, to) = (engine.clone(), to.to_owned());
        let names: Vec<_> = names.iter().map(|name| (*name).to_owned()).collect();
        move |worker: &Worker| images::save(&engine, &names, &to, worker)
    };
    let stopped = folder.path().join("stopped.tar");
    let (.., result) = run_until(
        |news| matches!(news, News::Step(_)),
        save(&["shop:1"], &stopped),
    );
    assert!(is_interrupted(&result) && files() == 0);
    let (.., result) = run(save(&["no-such:1"], &stopped));
    let error = result.unwrap_err().to_string();
    assert!(error.contains("no-such") && files() == 0, "{error}");

    let file = folder.path().join("shop.tar");
    let (lines, _, result) = run(save(&["shop:1", "other:1"], &file));
    result.unwrap();
    assert!(lines[0].starts_with("Saved "), "{lines:?}");
    assert_eq!(files(), 1);
    // One without a name goes by its ID.
    let bare = folder.path().join("bare.tar");
    run(save(&[&other], &bare)).2.unwrap();

    let load = |from: &Path| {
        let (engine, from) = (engine.clone(), from.to_owned());
        move |worker: &Worker| images::load(&engine, &from, worker)
    };
    docker.docker(&["rmi", "shop:1", "other:1", "ghcr.io/ana/shop:latest"]);
    docker.image("shop:1", "a new one");
    let here = |engine: &Engine| {
        let list = engine.get("/images/json", &[]).unwrap();
        let read = |value: &serde_json::Value| hidecore_client::model::Image {
            id: value["Id"].as_str().unwrap().to_owned(),
            tags: serde_json::from_value(value["RepoTags"].clone()).unwrap_or_default(),
            size: 0,
            created: 0,
            labels: Default::default(),
        };
        list.as_array()
            .unwrap()
            .iter()
            .map(read)
            .collect::<Vec<_>>()
    };
    let contents = images::contents(&file).unwrap().expect("it says");
    assert_eq!(contents.taken(&here(&engine)), ["shop:1"]);
    let (_, _, result) = run_until(|news| matches!(news, News::Step(_)), load(&file));
    assert!(is_interrupted(&result));
    let (lines, parts, result) = run(load(&file));
    result.unwrap();
    assert!(
        lines.contains(&"Loaded image: shop:1".to_owned()),
        "{lines:?}"
    );
    let Some(Part::Bytes { done, total }) = parts.last() else {
        panic!("{parts:?}");
    };
    assert!(done == total && *total > 10_000_000, "{parts:?}");
    assert_eq!(id(&docker, "shop:1"), shop);
    // The same again takes nothing from anybody.
    assert!(contents.taken(&here(&engine)).is_empty());

    let wrong = folder.path().join("wrong.tar");
    fs::write(&wrong, "no tar").unwrap();
    assert_eq!(images::contents(&wrong).unwrap(), None);
    let error = run(load(&wrong)).2.unwrap_err().to_string();
    assert!(error.contains("EOF") || error.contains("tar"), "{error}");
}

#[test]
#[ignore = "starts a Docker engine and pulls a registry"]
fn an_image_goes_to_a_registry_and_comes_back() {
    let docker = Daemon::start(&[]);
    let engine = Engine::connect(&docker.socket()).unwrap();
    // One that nothing else has now.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = port.local_addr().unwrap().to_string();
    drop(port);
    let listen = format!("REGISTRY_HTTP_ADDR={address}");
    docker.docker(&["pull", "-q", REGISTRY]);
    let run_it = ["run", "-d", "--name", "registry", "--network", "host"];
    let quiet = [
        "-e",
        "OTEL_TRACES_EXPORTER=none",
        "-e",
        "REGISTRY_HTTP_DEBUG_ADDR=127.0.0.1:0",
    ];
    let with = ["-e", &listen];
    docker.docker(&[&run_it[..], &with, &quiet, &[REGISTRY]].concat());
    let deadline = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(&address).is_err() {
        let says = || docker.command(&["logs", "registry"]).output().unwrap();
        assert!(
            Instant::now() < deadline,
            "it does not listen: {:?}",
            says()
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    docker.image("shop:1", &noise(20_000_000));
    let shop = id(&docker, "shop:1");
    let push = |name: &str| {
        let (engine, socket, id) = (engine.clone(), docker.socket(), shop.clone());
        let name = Name::parse(name).unwrap();
        move |worker: &Worker| images::push(&engine, &socket, &id, &name, worker)
    };
    let there = format!("{address}/ana/shop:1");
    let (.., result) = run_until(|news| matches!(news, News::Part(_)), push(&there));
    assert!(is_interrupted(&result));

    let (lines, parts, result) = run(push(&there));
    result.unwrap();
    assert!(lines.iter().any(|line| line.contains("digest: sha256:")));
    assert!(
        !lines.iter().any(|line| line.contains("Waiting")),
        "{lines:?}"
    );
    let Some(Part::Items { done, total }) = parts.last() else {
        panic!("nothing of the layers: {lines:?}");
    };
    assert!(done == total && *total > 1, "{parts:?}");
    assert_eq!(tags(&docker, &shop), format!("{there} shop:1"));

    // Pulled again, it is the one there and not the one that has its name since.
    docker.image(&there, "built here");
    let local = id(&docker, &there);
    let (socket, name) = (docker.socket(), there.clone());
    let again = move |worker: &Worker| {
        let engine = Engine::connect(&socket)?;
        images::pull_again(&engine, &socket, &local, &name, worker)
    };
    run(again).2.unwrap();
    assert_eq!(id(&docker, &there), shop);

    let error = run(push("shop:1")).2.unwrap_err().to_string();
    assert!(error.contains("no login for Docker Hub"), "{error}");
}
