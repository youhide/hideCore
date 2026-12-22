//! The guest agent's way to a container's pages (ADR 0021), against a real
//! Docker engine. It needs Linux, root, `dockerd` and a registry, so it runs
//! only when asked, as `live.rs` does.
#![cfg(target_os = "linux")]

use hidecore_client::testing::Daemon;
use hidecore_core::domains::{self, Place, Route, Site};
use hidecore_guest::containers;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const BUSYBOX: &str = "public.ecr.aws/docker/library/busybox:stable";

async fn get(daemon: &Daemon, id: &str, port: u16) -> std::io::Result<String> {
    let mut stream = containers::connect(&daemon.socket(), id, port).await?;
    stream.write_all(b"GET /name HTTP/1.0\r\n\r\n").await?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await?;
    Ok(answer
        .rsplit("\r\n\r\n")
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a Docker engine"]
async fn pages_of_containers_that_publish_nothing() {
    let daemon = Daemon::start(&[]);
    daemon.docker(&["pull", "--quiet", BUSYBOX]);
    daemon.docker(&["network", "create", "one"]);
    daemon.docker(&["network", "create", "--internal", "two"]);
    // Two projects with a `web` each, on the same port, and what else a
    // network can be.
    let serve = "mkdir /w; hostname > /w/name; exec httpd -f -h /w -p";
    let run = |name: &str, args: &[&str], listen: &str| {
        let labels = name.split_once('-').map(|(project, service)| {
            [
                format!("--label=com.docker.compose.project={project}"),
                format!("--label=com.docker.compose.service={service}"),
            ]
        });
        let labels: Vec<_> = labels.iter().flatten().map(String::as_str).collect();
        let script = format!("{serve} {listen}");
        let command = [BUSYBOX, "sh", "-c", &script];
        let name = ["--name", name];
        daemon.docker(&[&["run", "-d"], &name[..], &labels, args, &command].concat())
    };
    let shop = run(
        "shop-web",
        &["--network=one", "--expose=3000", "--hostname=s"],
        "3000",
    );
    let blog = run(
        "blog-web",
        &["--network=two", "--expose=3000", "--hostname=b"],
        "3000",
    );
    let beside = run("beside", &["--network=container:shop-web"], "4000");
    let host = run("onhost", &["--network=host", "--expose=38123"], "38123");
    let inside = run("inside", &["--network=one", "--expose=80"], "127.0.0.1:80");
    let alone = run("alone", &["--network=none", "--expose=80"], "80");

    let docker = bollard::Docker::connect_with_unix(
        daemon.socket().to_str().unwrap(),
        30,
        bollard::API_DEFAULT_VERSION,
    )
    .unwrap();
    let mut sites: Vec<Site> = Vec::new();
    for id in [&shop, &blog, &beside, &host, &inside, &alone] {
        let container = docker.inspect_container(id, None).await.unwrap();
        sites.push(containers::site(&container, 0, &Default::default()));
    }
    let leads = |name: &str| match domains::route(&sites, name) {
        Route::To {
            place: Place::Container(id),
            port,
        } => (id, port),
        other => panic!("{name}: {other:?}"),
    };
    for (name, answer) in [("web.shop", "s"), ("web.blog", "b"), ("shop", "s")] {
        let (id, port) = leads(name);
        assert_eq!(get(&daemon, &id, port).await.unwrap(), answer, "{name}");
    }
    let (id, port) = leads("onhost");
    assert!(!get(&daemon, &id, port).await.unwrap().is_empty());
    assert_eq!(get(&daemon, &beside, 4000).await.unwrap(), "s");
    // One that takes its time is waited for.
    let slow = [
        "run",
        "-d",
        "--network=one",
        "--name=slow",
        BUSYBOX,
        "sh",
        "-c",
    ];
    let script = "sleep 3; mkdir /w; echo late > /w/name; exec httpd -f -h /w -p 80";
    let slow = daemon.docker(&[&slow[..], &[script]].concat());
    assert_eq!(get(&daemon, &slow, 80).await.unwrap(), "late");

    let (id, port) = leads("inside");
    let error = get(&daemon, &id, port).await.unwrap_err().to_string();
    assert!(error.contains("nothing listens on port 80"), "{error}");
    let (id, port) = leads("alone");
    let error = get(&daemon, &id, port).await.unwrap_err().to_string();
    assert!(error.contains("no network"), "{error}");
}
