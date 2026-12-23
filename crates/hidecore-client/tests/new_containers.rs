//! Making containers, and making them again with other settings, on a real Docker engine:
//! `cargo test -p hidecore-client -- --ignored`, as root on Linux.
#![cfg(target_os = "linux")]

use std::io;
use std::net::TcpListener;
use std::sync::mpsc;
use std::time::Duration;

use hidecore_client::containers::{self, Mount, NewContainer, Published, Restart, Variable};
use hidecore_client::docker::Engine;
use hidecore_client::testing::Daemon;
use hidecore_client::work::{self, News, Worker};

/// Small, and not on Docker Hub, which limits how much an address may pull.
const BUSYBOX: &str = "public.ecr.aws/docker/library/busybox:stable";

/// Runs a job to its end: what it wrote, and how it ended.
fn work(
    job: impl FnOnce(&Worker) -> io::Result<()> + Send + 'static,
    stop_at: Option<&str>,
) -> (Vec<String>, io::Result<()>) {
    let (tell, told) = mpsc::channel();
    let working = work::begin(job, move |news| {
        let _ = tell.send(news);
    });
    let mut lines = Vec::new();
    loop {
        match told.recv_timeout(Duration::from_secs(60)).expect("it ends") {
            News::Lines(new) => lines.extend(new.into_iter().map(|line| line.text)),
            News::Step(step) if Some(step.as_str()) == stop_at => working.stop(),
            News::Step(_) | News::Part(_) => {}
            News::Ended(result) => return (lines, result),
        }
    }
}

struct Docker {
    daemon: Daemon,
    engine: Engine,
}

impl Docker {
    fn start() -> Self {
        let daemon = Daemon::start(&[]);
        let engine = Engine::connect(&daemon.socket()).unwrap();
        Self { daemon, engine }
    }

    /// An image with a command of its own.
    fn image(&self, tag: &str, lines: &str) {
        let context = tempfile::tempdir().unwrap();
        let text = format!("FROM {BUSYBOX}\n{lines}\n");
        std::fs::write(context.path().join("Dockerfile"), text).unwrap();
        let folder = context.path().to_str().unwrap();
        self.daemon.docker(&["build", "-q", "-t", tag, folder]);
    }

    fn inspect(&self, what: &str, format: &str) -> String {
        self.daemon.docker(&["inspect", what, "--format", format])
    }

    fn all(&self) -> Vec<String> {
        let names = self
            .daemon
            .docker(&["ps", "--all", "--format", "{{.Names}}"]);
        let mut names: Vec<_> = names.lines().map(str::to_owned).collect();
        names.sort();
        names
    }

    fn again(
        &self,
        id: &str,
        new: &NewContainer,
        stop_at: Option<&str>,
    ) -> (Vec<String>, io::Result<()>) {
        let (engine, socket) = (self.engine.clone(), self.daemon.socket());
        let (id, new) = (id.to_owned(), new.clone());
        work(
            move |worker| containers::make_again(&engine, &socket, &id, &new, worker),
            stop_at,
        )
    }
}

fn variable(name: &str, value: &str) -> Variable {
    Variable {
        name: name.into(),
        value: value.into(),
    }
}

#[test]
#[ignore = "starts a Docker engine"]
fn an_image_is_pulled_and_run() {
    let docker = Docker::start();
    let bare = BUSYBOX.trim_end_matches(":stable");
    assert!(!containers::has_image(&docker.engine, BUSYBOX).unwrap());
    let pull = |image: String| {
        let (engine, socket) = (docker.engine.clone(), docker.daemon.socket());
        let pull = move |worker: &Worker| containers::pull(&engine, &socket, &image, None, worker);
        work(pull, None).1
    };
    pull(BUSYBOX.into()).unwrap();
    assert!(containers::has_image(&docker.engine, BUSYBOX).unwrap());
    // Only the one that is meant, and not all that the registry has.
    pull(bare.into()).unwrap();
    let tags = docker.daemon.docker(&["images", "--format", "{{.Tag}}"]);
    let mut tags: Vec<_> = tags.lines().collect();
    tags.sort();
    assert_eq!(tags, ["latest", "stable"]);
    // The command line has been asked too, and says why.
    let refused = pull("public.ecr.aws/nobody/made-this-one:1".into()).unwrap_err();
    assert_ne!(refused.kind(), io::ErrorKind::Interrupted, "{refused}");

    docker.image("web:1", "EXPOSE 80\nCMD [\"sleep\", \"1000\"]");
    docker.daemon.docker(&["network", "create", "shop"]);
    let folder = tempfile::tempdir().unwrap();
    let free = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port().to_string();
    let new = NewContainer {
        name: "web".into(),
        image: "web:1".into(),
        ports: vec![Published::parse(&format!("127.0.0.1:{port}"), "80").unwrap()],
        mounts: vec![
            Mount::parse(folder.path().to_str().unwrap(), "/site", true).unwrap(),
            Mount::parse("data", "/data", false).unwrap(),
        ],
        variables: vec![variable("TOKEN", "hunter2=x")],
        network: Some("shop".into()),
        restart: Restart::UnlessStopped,
    };
    // Its port is taken: it says so, and nothing of it stays in the way.
    let refused = containers::run(&docker.engine, &new).unwrap_err();
    assert!(refused.to_string().contains(&port), "{refused}");
    assert!(docker.all().is_empty());
    drop(free);
    let id = containers::run(&docker.engine, &new).unwrap();
    assert_eq!(
        docker.inspect("web", "{{.Id}} {{.State.Running}}"),
        format!("{id} true")
    );
    let said = docker
        .daemon
        .docker(&["exec", "web", "sh", "-c", "echo $TOKEN; ls -d /site /data"]);
    assert_eq!(said, "hunter2=x\n/data\n/site");
    // What it was made with is what it says it was made with.
    let settings = containers::settings(&docker.engine, &id).unwrap();
    assert_eq!((settings.made_with, settings.removes_itself), (new, false));

    containers::rename(&docker.engine, &id, " shop-web ").unwrap();
    assert_eq!(docker.all(), ["shop-web"]);
    containers::pause(&docker.engine, &id).unwrap();
    assert_eq!(docker.inspect(&id, "{{.State.Status}}"), "paused");
}

#[test]
#[ignore = "starts a Docker engine"]
fn another_takes_its_place_with_what_was_not_changed() {
    let docker = Docker::start();
    docker.daemon.docker(&["pull", "-q", BUSYBOX]);
    docker.image(
        "web:1",
        "ENV VERSION=1\nVOLUME /cache\nCMD [\"sleep\", \"1000\"]",
    );
    docker.image(
        "web:2",
        "ENV VERSION=2\nVOLUME /cache\nCMD [\"sleep\", \"2000\"]",
    );
    for network in ["shop", "logs"] {
        docker.daemon.docker(&["network", "create", network]);
    }
    let made = [
        "run",
        "-d",
        "--name=web",
        "--network=shop",
        "--network-alias=store",
    ];
    let with = [
        "--env=TOKEN=hunter2",
        "--volume=data:/data",
        "--cap-add=NET_ADMIN",
        "--label=mine=yes",
        "--memory=64m",
        "--stop-timeout=1",
        "web:1",
    ];
    let id = docker.daemon.docker(&[&made[..], &with].concat());
    docker.daemon.docker(&["network", "connect", "logs", "web"]);
    docker.daemon.docker(&[
        "exec",
        "web",
        "sh",
        "-c",
        "echo kept > /cache/a; echo kept > /data/a; echo lost > /lost",
    ]);
    let volumes = docker.daemon.volumes();
    assert_eq!(volumes.len(), 2);

    let mut new = containers::settings(&docker.engine, &id).unwrap().made_with;
    assert_eq!(new.variables, [variable("TOKEN", "hunter2")]);
    new.image = "web:2".into();
    new.variables.push(variable("MORE", "1"));
    docker.again(&id, &new, None).1.unwrap();
    assert_eq!(docker.all(), ["web"]);
    assert_ne!(docker.inspect("web", "{{.Id}}"), id);
    let look = "echo $VERSION $TOKEN $MORE; cat /cache/a /data/a; ls /lost";
    let output = docker
        .daemon
        .command(&["exec", "web", "sh", "-c", look])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "2 hunter2 1\nkept\nkept\n"
    );
    assert_eq!(
        docker.daemon.volumes(),
        volumes,
        "none is lost or made anew"
    );
    let made = "{{.Config.Cmd}} {{.HostConfig.CapAdd}} {{.HostConfig.Memory}} {{.Config.Labels.mine}} \
                {{.Config.StopTimeout}}";
    assert_eq!(
        docker.inspect("web", made),
        "[sleep 2000] [CAP_NET_ADMIN] 67108864 yes 1"
    );
    let networks =
        "{{range $name, $one := .NetworkSettings.Networks}}{{$name}} {{$one.Aliases}} {{end}}";
    assert_eq!(docker.inspect("web", networks), "logs [] shop [store]");

    // Another name, and one that did not run.
    docker.daemon.docker(&["stop", "web"]);
    let id = docker.inspect("web", "{{.Id}}");
    let mut new = containers::settings(&docker.engine, &id).unwrap().made_with;
    new.name = "shop".into();
    docker.again(&id, &new, None).1.unwrap();
    assert_eq!(docker.all(), ["shop"]);
    assert_eq!(docker.inspect("shop", "{{.State.Running}}"), "true");
    assert_eq!(docker.daemon.volumes(), volumes);
}

#[test]
#[ignore = "starts a Docker engine"]
fn what_cannot_be_made_again_is_there_as_before() {
    let docker = Docker::start();
    docker.daemon.docker(&["pull", "-q", BUSYBOX]);
    docker.image(
        "web:1",
        "VOLUME /cache\nSTOPSIGNAL KILL\nCMD [\"sleep\", \"1000\"]",
    );
    docker.image("web:gone", "CMD [\"/there-is-none\"]");
    docker.image(
        "web:fails",
        "VOLUME /more\nCMD [\"sh\", \"-c\", \"echo oh no; exit 3\"]",
    );
    let id = docker.daemon.docker(&["run", "-d", "--name=web", "web:1"]);
    docker
        .daemon
        .docker(&["exec", "web", "sh", "-c", "echo mine > /own"]);
    docker
        .daemon
        .docker(&["run", "-d", "--name=taken", "web:1"]);
    let volumes = docker.daemon.volumes();
    let old = containers::settings(&docker.engine, &id).unwrap().made_with;
    let with = |change: fn(&mut NewContainer)| {
        let mut new = old.clone();
        change(&mut new);
        new
    };
    let as_before = |state: &str| {
        assert_eq!(docker.all(), ["taken", "web"]);
        let now = docker.inspect("web", "{{.Id}} {{.State.Status}}");
        assert_eq!(now, format!("{id} {state}"));
        assert_eq!(docker.daemon.volumes(), volumes);
    };
    let began = docker.inspect("web", "{{.State.StartedAt}}");
    // What Docker does not even make leaves the old one running all the while.
    for new in [
        with(|new| new.name = "taken".into()),
        with(|new| new.image = "public.ecr.aws/nobody/made-this-one:1".into()),
        with(|new| new.network = Some("nowhere".into())),
    ] {
        assert!(docker.again(&id, &new, None).1.is_err(), "{new:?}");
        as_before("running");
    }
    let still = docker.inspect("web", "{{.State.StartedAt}}");
    assert_eq!(still, began, "it was never stopped");

    let gone = with(|new| new.image = "web:gone".into());
    let error = docker.again(&id, &gone, None).1.unwrap_err().to_string();
    assert!(error.ends_with("The old one is back"), "{error}");
    as_before("running");
    assert_eq!(
        docker.daemon.docker(&["exec", "web", "cat", "/own"]),
        "mine"
    );

    docker.daemon.docker(&["pause", "web"]);
    let fails = with(|new| new.image = "web:fails".into());
    let (said, result) = docker.again(&id, &fails, None);
    let error = result.unwrap_err().to_string();
    assert!(error.contains("exit code 3"), "{error}");
    assert!(said.contains(&"oh no".to_owned()), "{said:?}");
    as_before("paused");
    docker.daemon.docker(&["unpause", "web"]);

    // Stopped by the user on the way.
    for step in [
        "Creating the new one",
        "Stopping the old one",
        "Starting the new one",
    ] {
        let error = docker.again(&id, &old, Some(step)).1.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted, "{step}: {error}");
        as_before("running");
    }

    let id = docker
        .daemon
        .docker(&["run", "-d", "--rm", "--name=once", "web:1"]);
    assert!(
        containers::settings(&docker.engine, &id)
            .unwrap()
            .removes_itself
    );
    assert!(docker.again(&id, &old, None).1.is_err());
    assert_eq!(docker.inspect("once", "{{.State.Running}}"), "true");
}
