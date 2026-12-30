//! The live picture against a real Docker engine, behind a daemon whose VM
//! is only a state. They need Linux, root, `dockerd` and a registry, so they
//! run only when asked:
//!
//! ```text
//! cargo test -p hidecore-client -- --ignored
//! ```
#![cfg(target_os = "linux")]

use std::io;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use hidecore_client::builds::BuildState;
use hidecore_client::files::{Name, Place};
use hidecore_client::live::{Action, Copy, Live, Snapshot};
use hidecore_client::model::{ContainerState, Project};
use hidecore_client::testing::{Daemon, FakeDaemon};
use hidecore_core::model::EngineState;

/// Small, and not on Docker Hub, which limits how much an address may pull.
const BUSYBOX: &str = "public.ecr.aws/docker/library/busybox:stable";

struct Window {
    live: Live,
    changed: Receiver<()>,
}

impl Window {
    fn open(daemon: &FakeDaemon) -> Self {
        let (tell, changed) = mpsc::channel();
        let live = Live::start(daemon.sockets(), move || {
            let _ = tell.send(());
        });
        Self { live, changed }
    }

    /// Waits for `what`, looking again only when told of a change.
    fn until(&self, what: &str, ready: impl Fn(&Snapshot) -> bool) -> Snapshot {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let snapshot = self.live.snapshot();
            if ready(&snapshot) {
                return snapshot;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(
                self.changed.recv_timeout(left).is_ok(),
                "never saw {what}: {snapshot:?}"
            );
        }
    }

    fn act(&self, action: Action) -> io::Result<()> {
        let (tell, done) = mpsc::channel();
        self.live
            .act(action, move |result| tell.send(result).unwrap());
        done.recv_timeout(Duration::from_secs(30)).unwrap()
    }
}

fn state(snapshot: &Snapshot, name: &str) -> Option<ContainerState> {
    snapshot
        .containers
        .iter()
        .find(|container| container.name == name)
        .map(|container| container.state)
}

fn run(docker: &Daemon, args: &[&str], script: &str) -> String {
    let base = ["run", "--detach", "--network=none"];
    docker.docker(&[&base, args, &[BUSYBOX, "sh", "-c", script]].concat())
}

#[test]
#[ignore = "starts a Docker engine"]
fn the_picture_follows_the_engine() {
    let docker = Daemon::start(&[]);
    docker.have(BUSYBOX);
    let daemon = FakeDaemon::start(&docker, EngineState::Stopped);
    let window = Window::open(&daemon);

    // Looking does not boot the VM.
    let asleep = window.until("a stopped engine", |now| now.engine.is_some());
    assert_eq!(asleep.engine, Some(EngineState::Stopped));
    std::thread::sleep(Duration::from_millis(500));
    assert!(!window.live.snapshot().loaded);
    assert_eq!((daemon.uses(), daemon.state()), (0, EngineState::Stopped));

    daemon.set(EngineState::Running);
    let first = window.until("the lists", |now| now.loaded);
    assert_eq!(first.images[0].tags, [BUSYBOX]);
    assert_eq!(first.networks.len(), 2, "{:?}", first.networks);

    // What others do shows by itself.
    let labels = ["--label", "com.docker.compose.project=shop"];
    let volume = ["--volume", "shop_db:/data", "--name", "db"];
    let id = run(&docker, &[&labels[..], &volume].concat(), "sleep 1000");
    let now = window.until("the new container and volume", |now| {
        state(now, "db") == Some(ContainerState::Running) && !now.volumes.is_empty()
    });
    let container = now.container(&id).unwrap();
    assert_eq!(container.project(), Some("shop"));
    assert_eq!(container.volumes, ["shop_db"]);
    assert_eq!(now.volumes[0].name, "shop_db");
    docker.docker(&["pause", "db"]);
    window.until("the pause", |now| {
        state(now, "db") == Some(ContainerState::Paused)
    });
    assert_eq!(daemon.uses(), 0, "looking does not count as use");

    // What the user does, does.
    window.act(Action::UnpauseContainer(id.clone())).unwrap();
    window
        .act(Action::StartContainer(id.clone()))
        .expect("it runs already");
    assert_eq!(daemon.uses(), 4, "two actions, two connections each");
    docker.docker(&["kill", "db"]);
    let now = window.until("the end", |now| {
        state(now, "db") == Some(ContainerState::Exited)
    });
    assert_eq!(now.container(&id).unwrap().exit_code, Some(137));
    window.act(Action::RestartContainer(id.clone())).unwrap();
    window.until("the restart", |now| {
        state(now, "db") == Some(ContainerState::Running)
    });
    let refused = window.act(Action::RemoveVolume("shop_db".into()));
    let refused = refused.unwrap_err().to_string();
    assert!(refused.contains("in use"), "{refused}");

    // A frozen VM keeps its picture, and goes on after the resume.
    daemon.set(EngineState::Frozen);
    let frozen = window.until("the freeze", |now| now.engine == Some(EngineState::Frozen));
    assert_eq!(state(&frozen, "db"), Some(ContainerState::Running));
    daemon.set(EngineState::Running);

    // The daemon is replaced.
    daemon.cut();
    window.until("no daemon", |now| now.engine.is_none());
    window.until("the daemon again", |now| {
        now.engine == Some(EngineState::Running)
    });
    window.act(Action::RemoveContainer(id)).unwrap();
    window.until("the removal", |now| {
        state(now, "db").is_none() && now.problem.is_none()
    });
    window.act(Action::RemoveVolume("shop_db".into())).unwrap();
    window.until("the volume's removal", |now| now.volumes.is_empty());

    // Stopping the VM stops what ran in it.
    run(&docker, &["--name", "left"], "sleep 1000");
    window.until("one more", |now| {
        state(now, "left") == Some(ContainerState::Running)
    });
    window.act(Action::StopEngine).unwrap();
    let stopped = window.until("the stop", |now| now.engine == Some(EngineState::Stopped));
    assert_eq!(state(&stopped, "left"), Some(ContainerState::Exited));
    window.act(Action::StartEngine).unwrap();
    window.until("it back", |now| {
        state(now, "left") == Some(ContainerState::Running)
    });
}

#[test]
#[ignore = "starts a Docker engine"]
fn a_container_from_close() {
    let docker = Daemon::start(&[]);
    docker.have(BUSYBOX);
    let daemon = FakeDaemon::start(&docker, EngineState::Running);
    let window = Window::open(&daemon);

    // Docker reads the two outputs apart, so only time keeps their order.
    let script = "echo started; sleep 0.1; echo oops >&2; i=0; while true; do i=$((i+1)); echo line $i; sleep 0.1; done";
    let id = run(
        &docker,
        &[
            "--env",
            "A=b=c",
            "--volume",
            "/tmp:/host:ro",
            "--workdir",
            "/host",
        ],
        script,
    );
    window.until("the container", |now| now.container(&id).is_some());

    let (tell, told) = mpsc::channel();
    window
        .live
        .details(&id, move |details| tell.send(details).unwrap());
    let details = told.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
    assert!(details.environment.contains(&("A".into(), "b=c".into())));
    assert_eq!(details.working_dir, "/host");
    assert_eq!(details.mounts[0].source, "/tmp");
    assert!(!details.mounts[0].writable && details.command.starts_with("sh -c"));

    let logs = window.live.logs(&[(id.clone(), "it".into())]);
    let texts = || -> Vec<String> {
        let lines = logs.lines();
        lines.lines.iter().map(|line| line.text.clone()).collect()
    };
    window.until("some lines", |_| texts().len() > 10);
    assert_eq!(texts()[0], "started");
    let error = logs
        .lines()
        .lines
        .iter()
        .any(|line| line.is_error && line.text == "oops");
    assert!(error);

    // Through a restart: nothing twice, nothing missing.
    docker.docker(&["restart", "--time", "0", &id]);
    window.until("the second start", |_| {
        texts().iter().filter(|text| *text == "started").count() == 2
    });
    window.until("lines after it", |_| {
        let texts = texts();
        let start = texts.iter().rposition(|text| text == "started").unwrap();
        texts.len() > start + 10
    });
    let numbers: Vec<usize> = texts()
        .iter()
        .filter_map(|text| text.strip_prefix("line ")?.parse().ok())
        .collect();
    let restart = numbers.iter().rposition(|number| *number == 1).unwrap();
    for run in [&numbers[..restart], &numbers[restart..]] {
        assert!(run.iter().copied().eq(1..=run.len()), "{run:?}");
    }

    let (tell, told) = mpsc::channel();
    let usage = window.live.usage(&id, move |usage| {
        let _ = tell.send(usage);
    });
    let sample = told.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(sample.memory > 0 && sample.cpus < 8.);
    drop(usage);
    while told.recv_timeout(Duration::from_secs(5)).is_ok() {}
    assert_eq!(told.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    assert_eq!(
        daemon.uses(),
        0,
        "looking closer does not count as use either"
    );

    // A terminal's output comes without frames.
    let id = run(
        &docker,
        &["--tty"],
        "printf '\\033[31mred\\033[0m\\n'; sleep 1000",
    );
    window.until("the second container", |now| now.container(&id).is_some());
    let logs = window.live.logs(&[(id.clone(), "it".into())]);
    window.until("its line", |_| !logs.lines().lines.is_empty());
    assert_eq!(logs.lines().lines[0].text, "red");
}

#[test]
#[ignore = "starts a Docker engine"]
fn a_whole_project() {
    // With its network, which the other tests do without.
    let docker = Daemon::start(&[]);
    docker.have(BUSYBOX);
    let daemon = FakeDaemon::start(&docker, EngineState::Running);
    let window = Window::open(&daemon);
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("compose.yaml");
    let service = |name: &str, needs: &str| {
        format!(
            "  {name}:\n    image: {BUSYBOX}\n    network_mode: none\n    init: true\n    \
             command: sh -c 'while true; do echo {name}; sleep 0.2; done'\n    \
             volumes: ['data:/data']\n{needs}"
        )
    };
    let compose = format!(
        "name: shop\nservices:\n{}{}volumes: {{ data: {{}} }}\n",
        service("db", ""),
        service("web", "    depends_on: [db]\n"),
    );
    std::fs::write(&file, compose).unwrap();
    let file = file.to_str().unwrap();
    docker.docker(&["compose", "--file", file, "up", "--detach"]);

    let running = |count: usize| {
        window.until("the project", |now| {
            let projects = Project::all(&now.containers);
            projects
                .first()
                .is_some_and(|project| project.running() == count)
        })
    };
    let now = running(2);
    let project = Project::all(&now.containers).remove(0);
    assert_eq!(project.folder.as_deref(), folder.path().to_str());
    assert_eq!(project.steps().len(), 2, "one needs the other");

    // Its output is one, in the order of time.
    let sources: Vec<_> = project
        .containers
        .iter()
        .map(|one| (one.id.clone(), one.service().unwrap().to_owned()))
        .collect();
    let logs = window.live.logs(&sources);
    window.until("lines of both", |_| {
        let lines = logs.lines();
        let of = |name| lines.lines.iter().filter(|line| line.text == name).count();
        of("db") > 5 && of("web") > 5
    });
    {
        let lines = logs.lines();
        assert!(lines.lines.iter().all(|line| *line.source == *line.text));
        assert!(lines.lines.iter().is_sorted_by_key(|line| line.time));
    }

    // An image with a project's labels, and what somebody runs from it.
    docker.docker(&["commit", "shop-db-1", "posing:1"]);
    let stranger = ["--detach", "--init", "--network=none", "--name=stranger"];
    docker.docker(&[&["run"], &stranger[..], &["posing:1"]].concat());
    let now = window.until("the stranger", |now| {
        state(now, "stranger") == Some(ContainerState::Running)
    });
    assert_eq!(Project::all(&now.containers)[0].containers.len(), 2);

    let name = || "shop".to_owned();
    window.act(Action::StopProject(name())).unwrap();
    running(0);
    window.act(Action::StartProject(name())).unwrap();
    running(2);
    window.act(Action::RestartProject(name())).unwrap();
    running(2);
    window.act(Action::RemoveProject(name())).unwrap();
    let now = window.until("the project gone", |now| now.containers.len() == 1);
    assert_eq!(
        state(&now, "stranger"),
        Some(ContainerState::Running),
        "it was never of the project"
    );
    docker.docker(&["rm", "--force", "stranger"]);
    docker.docker(&["rmi", "posing:1"]);
    window.until("nothing left", |now| {
        now.containers.is_empty() && now.images.len() == 1
    });
    assert_eq!(now.volumes[0].name, "shop_data", "the data stays");
    let gone = window.act(Action::StartProject(name()));
    assert!(gone.is_err());

    // An image goes with all its names.
    docker.docker(&["tag", BUSYBOX, "again:1"]);
    let now = window.until("the new tag", |now| now.images[0].tags.len() == 2);
    window
        .act(Action::RemoveImage(now.images[0].tags.clone()))
        .unwrap();
    window.until("no image", |now| now.images.is_empty());
}

/// A project whose services wait for each other, started as Compose would.
#[test]
#[ignore = "starts a Docker engine"]
fn a_project_that_waits() {
    let docker = Daemon::start(&[]);
    docker.have(BUSYBOX);
    let daemon = FakeDaemon::start(&docker, EngineState::Running);
    let window = Window::open(&daemon);
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("compose.yaml");
    // `db` is ready two seconds after each start, unless told to be broken.
    let service = |name: &str, script: &str, more: &str| {
        format!(
            "  {name}:\n    image: {BUSYBOX}\n    network_mode: none\n    init: true\n    \
             command: [sh, -c, '{script}']\n    volumes: ['data:/data']\n    {more}\n"
        )
    };
    let compose = format!(
        "name: shop\nservices:\n{}{}{}volumes: {{ data: {{}} }}\n",
        service(
            "db",
            "rm -f /ready; sleep 2; touch /ready; sleep 1000",
            "healthcheck: { test: 'test ! -f /data/broken && test -f /ready', interval: 1s, retries: 4 }",
        ),
        service(
            "migrate",
            "test ! -f /data/wrong",
            "depends_on: { db: { condition: service_healthy } }",
        ),
        service(
            "web",
            "sleep 1000",
            "depends_on: { migrate: { condition: service_completed_successfully } }",
        ),
    );
    std::fs::write(&file, compose).unwrap();
    let file = file.to_str().unwrap();
    docker.docker(&["compose", "--file", file, "up", "--detach"]);
    let time = |name: &str, what: &str| -> String {
        let format = format!("{{{{.State.{what}}}}}");
        docker.docker(&["inspect", "--format", &format, name])
    };
    let start = || window.act(Action::StartProject("shop".into()));
    let stop = || window.act(Action::StopProject("shop".into())).unwrap();

    stop();
    let before = Instant::now();
    start().unwrap();
    assert!(
        before.elapsed() > Duration::from_secs(2),
        "db takes that long"
    );
    // Docker's times have one format, whose order is that of time.
    assert!(time("shop-db-1", "StartedAt") < time("shop-migrate-1", "StartedAt"));
    assert!(time("shop-migrate-1", "FinishedAt") < time("shop-web-1", "StartedAt"));
    assert_eq!(time("shop-web-1", "Status"), "running");

    // Touches a file in the volume, which decides how the next start goes.
    let touch = |file: &str| {
        let path = format!("/data/{file}");
        docker.docker(&[
            "run",
            "--rm",
            "--volume",
            "shop_data:/data",
            BUSYBOX,
            "touch",
            &path,
        ]);
    };
    stop();
    touch("wrong");
    assert_eq!(
        start().unwrap_err().to_string(),
        "shop-web-1: not started, because shop-migrate-1 failed with exit code 1"
    );
    assert_eq!(time("shop-web-1", "Status"), "exited");

    stop();
    touch("broken");
    assert_eq!(
        start().unwrap_err().to_string(),
        "shop-migrate-1: not started, because shop-db-1 is unhealthy"
    );
}

#[test]
#[ignore = "starts a Docker engine"]
fn what_all_of_them_use() {
    let docker = Daemon::start(&[]);
    docker.have(BUSYBOX);
    let daemon = FakeDaemon::start(&docker, EngineState::Running);
    let window = Window::open(&daemon);
    let busy = run(&docker, &["--cpus", "0.5"], "while true; do :; done");
    let idle = run(&docker, &[], "sleep 1000");
    window.until("both", |now| {
        let mut states = now.containers.iter().map(|container| container.state);
        now.containers.len() == 2 && states.all(|state| state == ContainerState::Running)
    });

    let (tell, told) = mpsc::channel();
    let looking = window.live.activity(move |sample| {
        let _ = tell.send(sample);
    });
    let next = || told.recv_timeout(Duration::from_secs(10)).unwrap();
    let first = next();
    let second = next();
    assert_eq!(first.loads.len(), 2, "{first:?}");
    let cpus = second.loads[&busy].cpus;
    assert!((0.3..0.7).contains(&cpus), "{cpus} of the 0.5 it may");
    assert!(second.loads[&idle].cpus < 0.05);
    assert!(second.loads[&idle].memory > 0 && second.memory > 1 << 28);
    assert!(second.processors > 0);
    let vm = second.vm.expect("the daemon knows");
    assert!(
        (0.4..0.6).contains(&vm.cpus) && vm.memory == 1 << 30,
        "{vm:?}"
    );
    assert_eq!(daemon.uses(), 0, "looking does not count as use");

    // One more and one less, as they come and go.
    docker.docker(&["rm", "--force", &idle]);
    while next().loads.contains_key(&idle) {}

    // A frozen VM is left alone.
    daemon.set(EngineState::Frozen);
    window.until("the freeze", |now| now.engine == Some(EngineState::Frozen));
    std::thread::sleep(Duration::from_millis(200));
    while told.try_recv().is_ok() {}
    assert!(told.recv_timeout(Duration::from_secs(3)).is_err());
    daemon.set(EngineState::Running);
    next();

    drop(looking);
    while told.recv_timeout(Duration::from_secs(5)).is_ok() {}
    assert_eq!(told.try_recv(), Err(mpsc::TryRecvError::Disconnected));
}

#[test]
#[ignore = "starts a Docker engine"]
fn a_window_opened_while_the_engine_is_frozen_reads_it_once() {
    let docker = Daemon::start(&[]);
    docker.have(BUSYBOX);
    let daemon = FakeDaemon::start(&docker, EngineState::Frozen);
    let window = Window::open(&daemon);
    let first = window.until("the lists", |now| now.loaded);
    assert_eq!(first.images[0].tags, [BUSYBOX]);

    // From then on it is left alone.
    daemon.set(EngineState::Frozen);
    window.until("the freeze", |now| now.engine == Some(EngineState::Frozen));
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!((daemon.uses(), daemon.state()), (0, EngineState::Frozen));
}

#[test]
#[ignore = "starts a Docker engine"]
fn what_the_user_opens_has_a_paused_engine_go_on() {
    let docker = Daemon::start(&[]);
    docker.have(BUSYBOX);
    let id = docker.docker(&[
        "run",
        "--detach",
        BUSYBOX,
        "sh",
        "-c",
        "echo here; sleep 900",
    ]);
    let daemon = FakeDaemon::start(&docker, EngineState::Running);
    let window = Window::open(&daemon);
    window.until("the lists", |now| now.container(&id).is_some());
    let pause = |to: EngineState| {
        daemon.set(to);
        window.until("the pause", |now| now.engine == Some(to));
    };
    let (tell, told) = mpsc::channel();
    let details = || {
        let tell = tell.clone();
        window.live.details(&id, move |details| {
            let _ = tell.send(details.is_ok());
        });
        told.recv_timeout(Duration::from_secs(10)).unwrap()
    };

    pause(EngineState::Frozen);
    let logs = window.live.logs(&[(id.clone(), "it".into())]);
    window.until("its line", |_| {
        logs.lines().lines.iter().any(|line| line.text == "here")
    });
    pause(EngineState::Frozen);
    assert!(details());

    // One that sleeps goes on sleeping.
    pause(EngineState::Stopped);
    assert!(!details());
    assert_eq!((daemon.uses(), daemon.state()), (0, EngineState::Stopped));
}

#[test]
#[ignore = "starts a Docker engine"]
fn builds_as_they_happen() {
    let docker = Daemon::start(&[]);
    docker.have(BUSYBOX);
    let daemon = FakeDaemon::start(&docker, EngineState::Running);
    let window = Window::open(&daemon);
    window.until("the lists", |now| now.loaded);
    let folder = tempfile::tempdir().unwrap();
    let file = |name: &str, commands: &str| {
        let text = format!("FROM {BUSYBOX}\nARG WHO\n{commands}\n");
        std::fs::write(folder.path().join(name), text).unwrap();
        folder.path().join(name).display().to_string()
    };
    let path = folder.path().to_str().unwrap();
    let slow = file(
        "Dockerfile",
        "RUN echo hello $WHO; echo oops >&2\nRUN for i in 1 2 3 4; do echo line $i; sleep 0.5; done",
    );
    let bad = file("Bad", "RUN echo broken; exit 3");

    std::thread::scope(|scope| {
        scope.spawn(|| {
            docker.docker(&[
                "build",
                "--network",
                "none",
                "--file",
                &slow,
                "--tag",
                "one:1",
                "--build-arg",
                "WHO=ana",
                path,
            ])
        });
        let now = window.until("the build", |now| !now.builds.is_empty());
        let build = &now.builds[0];
        assert_eq!(
            (build.name().as_str(), &build.state),
            ("one:1", &BuildState::Running)
        );
        assert_eq!(build.arguments["WHO"], "ana");

        // Its steps, while it runs.
        let building = window.live.build(&build.id);
        window.until("a line", |_| {
            let progress = building.progress();
            assert!(!progress.ended);
            progress
                .steps
                .iter()
                .any(|step| step.lines.iter().any(|line| line.text == "line 1"))
        });
        window.until("the end", |_| building.progress().ended);
        let progress = building.progress();
        assert_eq!(progress.problem, None);
        let hello = progress
            .steps
            .iter()
            .find(|step| step.name.contains("hello"))
            .unwrap();
        let mut lines: Vec<_> = hello
            .lines
            .iter()
            .map(|line| (line.text.as_str(), line.is_error))
            .collect();
        // Two streams: BuildKit does not say which came first.
        lines.sort_unstable();
        assert_eq!(lines, [("hello ana", false), ("oops", true)]);
        assert!(progress.steps.iter().all(|step| step.ended.is_some()));
    });
    let now = window.until("it done", |now| now.builds[0].state == BuildState::Done);
    assert!(now.builds[0].seconds(Default::default()) > 1.5 && now.builds[0].steps > 3);
    assert_eq!(now.builds[0].folder.as_deref(), Some(path));

    let failed = docker
        .command(&["build", "--network", "none", "--file", &bad, path])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    let failed_first = |now: &Snapshot| matches!(now.builds[0].state, BuildState::Failed(_));
    let now = window.until("the failure", failed_first);
    assert_eq!(now.builds.len(), 2);
    assert!(
        now.builds[0].name().ends_with("/Bad"),
        "{:?}",
        now.builds[0]
    );
    // One that ended comes whole.
    let building = window.live.build(&now.builds[0].id);
    window.until("its steps", |_| building.progress().ended);
    let step = building
        .progress()
        .steps
        .iter()
        .find(|step| step.error.is_some())
        .cloned()
        .unwrap();
    assert_eq!(step.lines[0].text, "broken");
    assert!(step.error.unwrap().contains("exit code: 3"));
    let none = window.live.build("nothing");
    window.until("no such build", |_| none.progress().ended);
    assert!(none.progress().problem.is_some());
    assert_eq!(daemon.uses(), 0, "looking does not count as use");

    window
        .act(Action::RemoveBuild(now.builds[0].id.clone()))
        .unwrap();
    window.until("the removal", |now| now.builds.len() == 1);

    // After the VM was away, the same.
    daemon.set(EngineState::Stopped);
    window.until("the stop", |now| now.engine == Some(EngineState::Stopped));
    daemon.set(EngineState::Running);
    window.until("it back", |now| now.engine == Some(EngineState::Running));
    docker.docker(&[
        "build",
        "--network",
        "none",
        "--file",
        &slow,
        "--tag",
        "two:1",
        path,
    ]);
    window.until("one more", |now| {
        now.builds[0].name() == "two:1" && now.builds.len() == 2
    });
}

#[test]
#[ignore = "starts a Docker engine"]
fn the_files_of_volumes_and_images() {
    let docker = Daemon::start(&[]);
    docker.have(BUSYBOX);
    docker.docker(&["volume", "create", "data"]);
    let daemon = FakeDaemon::start(&docker, EngineState::Stopped);
    let live = Live::start(daemon.sockets(), || {});
    let names = |path: &str| -> Vec<Name> {
        let names = path.split('/').filter(|name| !name.is_empty());
        names.map(|name| Name::new(name.as_bytes())).collect()
    };
    let folder = |place: &Place, path: &str| {
        let (tell, done) = mpsc::channel();
        live.folder(place, &names(path), move |entries| {
            tell.send(entries).unwrap();
        });
        let entries = done.recv_timeout(Duration::from_secs(20)).unwrap()?;
        let mut entries: Vec<_> = entries.iter().map(|one| one.name.to_string()).collect();
        entries.sort();
        io::Result::Ok(entries)
    };
    let file = |place: &Place, path: &str| {
        let (tell, done) = mpsc::channel();
        live.file(place, &names(path), move |file| tell.send(file).unwrap());
        done.recv_timeout(Duration::from_secs(20)).unwrap()
    };
    let data = Place::Volume {
        name: "data".into(),
    };
    let image = Place::Image {
        name: BUSYBOX.into(),
    };

    // Looking does not wake the VM.
    assert!(folder(&data, "").is_err());
    assert_eq!((daemon.uses(), daemon.state()), (0, EngineState::Stopped));
    daemon.set(EngineState::Running);

    // A volume in use, as it is now.
    let writer = run(
        &docker,
        &["--volume=data:/data", "--name=writer"],
        "mkdir /data/logs; ln -s /etc/passwd /data/out; echo one > /data/logs/a; sleep 600",
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    while folder(&data, "logs").ok() != Some(vec!["a".to_owned()]) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(50));
    }
    docker.docker(&["exec", &writer, "sh", "-c", "echo two >> /data/logs/a"]);
    let shown = file(&data, "logs/a").unwrap();
    assert_eq!(shown.lines.unwrap(), ["one", "two"]);
    // The host's, or the container's: neither is in the volume.
    assert!(file(&data, "out").is_err());

    // An image, through its own symlinks, and nothing of it stays behind.
    let leases = || {
        let state = docker
            .socket()
            .with_file_name("exec/containerd/containerd.sock");
        let output = std::process::Command::new("ctr")
            .args(["--address", state.to_str().unwrap(), "--namespace=moby"])
            .args(["snapshots", "ls"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let output = String::from_utf8(output.stdout).unwrap();
        output.matches("hidecore-files-").count()
    };
    let root = folder(&image, "").unwrap();
    assert!(
        root.contains(&"bin".to_owned()) && root.contains(&"etc".to_owned()),
        "{root:?}"
    );
    let passwd = file(&image, "etc/passwd").unwrap().lines.unwrap();
    assert!(passwd[0].starts_with("root:"), "{passwd:?}");
    assert_eq!(file(&image, "bin/busybox").unwrap().lines, None);
    let deadline = Instant::now() + Duration::from_secs(5);
    while leases() != 0 {
        assert!(Instant::now() < deadline, "views stay behind");
        std::thread::sleep(Duration::from_millis(50));
    }
    let missing = Place::Image {
        name: "nobody/made-this".into(),
    };
    let error = folder(&missing, "").unwrap_err().to_string();
    assert!(error.contains("No such image"), "{error}");
    assert_eq!(daemon.uses(), 0);

    // A container has what it wrote over its image, whether it runs or not. What is
    // mounted in it is somewhere else.
    let id = run(&docker, &["--volume=data:/data"], "sleep 600");
    let write = "echo mine > /etc/own; rm /etc/passwd; ln -s /etc/own /link";
    docker.docker(&["exec", &id, "sh", "-c", write]);
    let own = Place::Container { id: id.clone() };
    let look = || {
        assert!(folder(&own, "").unwrap().contains(&"data".to_owned()));
        assert!(!folder(&own, "etc").unwrap().contains(&"passwd".to_owned()));
        for file_of in ["etc/own", "link"] {
            assert_eq!(file(&own, file_of).unwrap().lines.unwrap(), ["mine"]);
        }
    };
    look();
    for mounted in ["data", "proc"] {
        let error = folder(&own, mounted).unwrap_err().to_string();
        assert!(error.contains("is mounted there"), "{error}");
    }
    docker.docker(&["kill", &id]);
    look();
    assert_eq!(daemon.uses(), 0);

    // Saving is use, and what is saved is what was there.
    let save = |place: &Place, path: &str, to: &std::path::Path| {
        let (tell, done) = mpsc::channel();
        let _copying = live.copy(place, &names(path), to.to_path_buf(), move |copy| {
            if let Copy::Ended(result) = copy {
                tell.send(result).unwrap();
            }
        });
        done.recv_timeout(Duration::from_secs(30)).unwrap()
    };
    let target = tempfile::tempdir().unwrap();
    let to = target.path().join("saved");
    let copied = save(&data, "", &to).unwrap();
    assert_eq!((copied.files, copied.bytes), (2, 8));
    assert_eq!(
        std::fs::read_to_string(to.join("logs/a")).unwrap(),
        "one\ntwo\n"
    );
    assert_eq!(
        std::fs::read_link(to.join("out")).unwrap().to_str(),
        Some("/etc/passwd")
    );
    assert_eq!(daemon.uses(), 1);
    // Not over what is there.
    assert!(save(&data, "", &to).is_err());
    assert!(to.join("logs/a").exists());
    let bin = target.path().join("bin");
    let copied = save(&image, "bin", &bin).unwrap();
    assert!(
        copied.files > 100 && copied.left_out.is_empty(),
        "{copied:?}"
    );

    // Given up, nothing of it stays.
    docker.docker(&[
        "exec",
        &writer,
        "sh",
        "-c",
        "head -c 300000000 /dev/zero > /data/big",
    ]);
    let big = target.path().join("big");
    let (tell, news) = mpsc::channel();
    let copying = live.copy(&data, &names("big"), big.clone(), move |copy| {
        let _ = tell.send(matches!(copy, Copy::Ended(Err(_))));
    });
    assert!(!news.recv_timeout(Duration::from_secs(20)).unwrap());
    drop(copying);
    while !news.recv_timeout(Duration::from_secs(20)).unwrap() {}
    assert_eq!(std::fs::read_dir(target.path()).unwrap().count(), 2);
}
