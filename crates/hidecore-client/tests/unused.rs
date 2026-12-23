//! What nothing uses, and long work, on a real Docker engine:
//! `cargo test -p hidecore-client -- --ignored`, as root on Linux.
#![cfg(target_os = "linux")]

use std::fs;
use std::io;
use std::sync::mpsc;
use std::time::Duration;

use hidecore_client::docker::{Engine, Payload};
use hidecore_client::testing::Daemon;
use hidecore_client::unused::{self, Unused, What};
use hidecore_client::work::{self, News, Part, Worker};

/// Large enough to tell how it goes, and not on Docker Hub, which limits how much an
/// address may pull.
const DEBIAN: (&str, &str) = ("public.ecr.aws/docker/library/debian", "stable-slim");

/// Runs a job to its end: what it wrote, how much it said was done, and how it ended.
fn run(
    job: impl FnOnce(&Worker) -> io::Result<()> + Send + 'static,
) -> (Vec<String>, Vec<Part>, io::Result<()>) {
    let (tell, told) = mpsc::channel();
    let _working = work::begin(job, move |news| {
        let _ = tell.send(news);
    });
    let (mut lines, mut parts) = (Vec::new(), Vec::new());
    loop {
        match told.recv_timeout(Duration::from_secs(60)).expect("it ends") {
            News::Lines(new) => lines.extend(new.into_iter().map(|line| line.text)),
            News::Part(part) => parts.push(part),
            News::Step(_) => {}
            News::Ended(result) => return (lines, parts, result),
        }
    }
}

fn names(unused: &[Unused]) -> Vec<&str> {
    unused.iter().map(|one| one.name.as_str()).collect()
}

fn delete(engine: &Engine, what: What, chosen: &[Unused]) -> (Vec<String>, io::Result<()>) {
    let (engine, chosen) = (engine.clone(), chosen.to_vec());
    let (lines, _, result) = run(move |worker| unused::delete(&engine, what, &chosen, worker));
    (lines, result)
}

#[test]
#[ignore = "starts a Docker engine"]
fn what_nothing_uses_goes_and_the_rest_stays() {
    let docker = Daemon::start(&[]);
    let engine = Engine::connect(&docker.socket()).unwrap();
    let find = |what| unused::find(&engine, what).unwrap();

    // A stopped container needs what it was made with.
    docker.image("used:1", "in use");
    docker.image("spare:1", &"0123456789".repeat(1000));
    docker.docker(&["tag", "spare:1", "spare:2"]);
    for network in ["used", "spare", "other"] {
        docker.docker(&["network", "create", network]);
    }
    docker.docker(&["volume", "create", "named"]);
    docker.docker(&["volume", "create"]);
    let mounts = ["--volume", "used:/data", "--network", "used"];
    docker.docker(&[&["create", "--name", "web"], &mounts[..], &["used:1"]].concat());

    let networks = find(What::Networks);
    assert_eq!(names(&networks), ["other", "spare"]);
    assert!(networks.iter().all(|one| one.size.is_none()));
    let images = find(What::Images);
    assert_eq!(names(&images), ["spare:1"]);
    assert!(images[0].size.unwrap() >= 10_000, "{images:?}");
    let volumes = find(What::Volumes);
    assert_eq!(volumes.len(), 2);
    let precious: Vec<_> = volumes.iter().filter(|one| one.precious).collect();
    assert_eq!(precious[0].name, "named");
    assert_eq!(precious.len(), 1, "not the one Docker named");
    fs::write(docker.files("named").join("file"), [b'a'; 5000]).unwrap();
    let named = |one: &Unused| one.name == "named" && one.size == Some(5000);
    assert!(find(What::Volumes).iter().any(named));

    // One is used since it was shown: it stays, the others go, and the error says so.
    docker.docker(&["create", "--name", "db", "--network", "other", "used:1"]);
    let (lines, result) = delete(&engine, What::Networks, &networks);
    assert_eq!(lines[1], "Deleted spare");
    let error = result.unwrap_err().to_string();
    assert!(error.starts_with("other: it is in use again"), "{error}");
    assert!(find(What::Networks).is_empty());

    // Only what was chosen goes, an image with all its names.
    let anonymous: Vec<_> = volumes
        .iter()
        .filter(|one| !one.precious)
        .cloned()
        .collect();
    delete(&engine, What::Volumes, &anonymous).1.unwrap();
    assert_eq!(docker.volumes(), ["named", "used"]);
    delete(&engine, What::Images, &images).1.unwrap();
    assert!(find(What::Images).is_empty());

    // What does not run can go, and leaves its volumes.
    let containers = find(What::Containers);
    assert_eq!(names(&containers), ["db", "web"]);
    delete(&engine, What::Containers, &containers).1.unwrap();
    assert_eq!(docker.volumes(), ["named", "used"]);
    assert_eq!(names(&find(What::Images)), ["used:1"]);
}

#[test]
#[ignore = "starts a Docker engine"]
fn a_pull_tells_how_much_is_there_and_why_it_fails() {
    let docker = Daemon::start(&[]);
    let engine = Engine::connect(&docker.socket()).unwrap();
    let pull = |engine: Engine, name: &'static str, tag: &'static str| {
        move |worker: &Worker| {
            let query = [("fromImage", name), ("tag", tag)];
            worker.follow(engine.stream("POST", "/images/create", &query, Payload::Nothing)?)
        }
    };
    let (lines, parts, result) = run(pull(engine.clone(), DEBIAN.0, DEBIAN.1));
    result.unwrap();
    assert!(
        lines.iter().any(|line| line.contains("Digest")),
        "{lines:?}"
    );
    let Some(Part::Bytes { done, total }) = parts.last() else {
        panic!("nothing of the layers: {lines:?}");
    };
    assert!(done == total && *total > 100_000, "{parts:?}");

    let (_, _, result) = run(pull(engine.clone(), DEBIAN.0, "no-such-tag"));
    let error = result.unwrap_err().to_string();
    assert!(error.contains("not found"), "{error}");

    // Stopped at its first word, nothing of it stays.
    docker.docker(&["rmi", &format!("{}:{}", DEBIAN.0, DEBIAN.1)]);
    let (tell, told) = mpsc::channel();
    let working = work::begin(pull(engine, DEBIAN.0, DEBIAN.1), move |news| {
        let _ = tell.send(news);
    });
    told.recv_timeout(Duration::from_secs(30)).unwrap();
    working.stop();
    let ended = told.iter().find_map(|news| match news {
        News::Ended(result) => Some(result),
        _ => None,
    });
    let kind = ended.unwrap().unwrap_err().kind();
    assert_eq!(kind, io::ErrorKind::Interrupted);
}
