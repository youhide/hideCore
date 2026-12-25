//! With a real `sshd`, and a `dockerd` behind it where one is needed. They need Linux and
//! root: `scripts/check-docker-client.sh remote`.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::keep::Remote;
use super::tunnel::Place;
use super::{About, Address, Answer, Question, State, Stuck};
use crate::docker::{Engine, Payload};
use crate::live::{Action, Live};
use crate::testing::Daemon;

const PATIENCE: Duration = Duration::from_secs(30);
const BUSYBOX: &str = "public.ecr.aws/docker/library/busybox:stable";

/// Another computer, which is this one, and the settings of the user that goes there.
struct Server {
    folder: tempfile::TempDir,
    sshd: Option<Child>,
    port: u16,
    /// Whether each connection has an `ssh` of its own, as on Windows.
    each: bool,
}

fn run(program: &str, arguments: &[&str]) {
    let output = Command::new(program).args(arguments).output().unwrap();
    assert!(
        output.status.success(),
        "{program} {arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

impl Server {
    /// `more` is for the settings of the server.
    fn start(more: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        // It asks that nobody else can write there.
        fs::create_dir_all("/run/sshd").unwrap();
        // Below those that the system gives to whoever connects, which would take it while
        // the server is away.
        static NEXT: AtomicU16 = AtomicU16::new(22100);
        let port = loop {
            let port = NEXT.fetch_add(1, Ordering::Relaxed);
            if TcpListener::bind(("127.0.0.1", port)).is_ok() {
                break port;
            }
        };
        let mut server = Self {
            folder,
            sshd: None,
            port,
            each: false,
        };
        for key in ["host", "user"] {
            let file = server.path(key);
            run(
                "ssh-keygen",
                &["-q", "-t", "ed25519", "-N", "", "-f", &file],
            );
        }
        let settings = format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nAuthorizedKeysFile {}\n\
             PidFile none\nStrictModes no\nUsePAM no\n{more}\nPasswordAuthentication no\n\
             PermitRootLogin prohibit-password\n",
            server.path("host"),
            server.path("user.pub"),
        );
        fs::write(server.path("sshd_config"), settings).unwrap();
        server.settings("");
        server.know("host.pub");
        server.wake();
        server
    }

    fn path(&self, name: &str) -> String {
        self.folder.path().join(name).display().to_string()
    }

    /// The user's settings, with `more` of them for the host `far`.
    fn settings(&self, more: &str) {
        let known = self.path("known_hosts");
        let user = self.path("user");
        let settings = format!(
            "Host far way\nHostName 127.0.0.1\nPort {}\nUser root\nIdentityFile {user}\n\
             IdentitiesOnly yes\nUserKnownHostsFile {known}\n{more}\n",
            self.port
        );
        fs::write(self.path("ssh_config"), settings).unwrap();
    }

    /// Has the user know a server by this key.
    fn know(&self, key: &str) {
        let key = fs::read_to_string(self.path(key)).unwrap();
        let known = format!("[127.0.0.1]:{} {key}", self.port);
        fs::write(self.path("known_hosts"), known).unwrap();
    }

    fn known(&self) -> String {
        fs::read_to_string(self.path("known_hosts")).unwrap()
    }

    fn wake(&mut self) {
        let sshd = Command::new("/usr/sbin/sshd")
            .args(["-D", "-f", &self.path("sshd_config")])
            .args(["-E", &self.path("sshd.log")])
            .stdin(Stdio::null())
            .spawn()
            .expect("sshd is installed");
        self.sshd = Some(sshd);
        let until = Instant::now() + PATIENCE;
        while TcpStream::connect(("127.0.0.1", self.port)).is_err() {
            assert!(Instant::now() < until, "sshd did not start");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// With all of its connections, as when the power goes.
    fn fall(&mut self) {
        let mut sshd = self.sshd.take().unwrap();
        let of = |parent: u32| -> Vec<u32> {
            let children = format!("/proc/{parent}/task/{parent}/children");
            let children = fs::read_to_string(children).unwrap_or_default();
            children
                .split_whitespace()
                .map(|one| one.parse().unwrap())
                .collect()
        };
        let mut all = vec![sshd.id()];
        let mut at = 0;
        while at < all.len() {
            all.extend(of(all[at]));
            at += 1;
        }
        for process in all {
            let process = rustix::process::Pid::from_raw(process as i32).unwrap();
            let _ = rustix::process::kill_process(process, rustix::process::Signal::KILL);
        }
        sshd.wait().unwrap();
    }

    fn one_each(mut self) -> Self {
        self.each = true;
        self
    }

    fn place(&self) -> Place {
        let settings = vec![self.path("ssh_config").into()];
        let place = Place::by(&self.folder.path().join("run"), settings).unwrap();
        match self.each {
            true => place.with_one_each(),
            false => place,
        }
    }

    fn connect(&self, address: &str) -> (Remote, Receiver<State>) {
        let (tell, told) = mpsc::channel();
        let address = Address::parse(address).unwrap();
        let place = self.place().helped_by(helper());
        let remote = Remote::at(address, place, move |state| {
            let _ = tell.send(state);
        });
        (remote.unwrap(), told)
    }

    /// The Docker behind the socket at `path`, followed as the app does.
    fn live(&self, path: &str) -> Live {
        let address = Address::parse(&format!("ssh://far{path}")).unwrap();
        Live::far_at("nas", address, self.place(), || {}).unwrap()
    }

    /// The first state that is not only on its way.
    fn comes_to(&self, address: &str) -> State {
        let (_remote, told) = self.connect(address);
        settled(&told)
    }

    /// The folders of its connections.
    fn left(&self) -> Vec<PathBuf> {
        let run = fs::read_dir(self.folder.path().join("run")).unwrap();
        run.map(|one| one.unwrap().path()).collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if self.sshd.is_some() {
            self.fall();
        }
    }
}

/// Stands for the app: this program is that of the tests. Cargo builds it with them, but
/// not when only some are asked for.
fn helper() -> PathBuf {
    let ours = std::env::current_exe().unwrap();
    let mut above = ours.ancestors().map(|folder| folder.join("examples/asks"));
    above
        .find(|path| path.is_file())
        .expect("cargo build -p hidecore-client --example asks")
}

fn settled(told: &Receiver<State>) -> State {
    loop {
        match told.recv_timeout(PATIENCE).expect("a state") {
            State::Connecting => {}
            state => return state,
        }
    }
}

fn eventually(what: &str, is: impl Fn() -> bool) {
    let until = Instant::now() + PATIENCE;
    while !is() {
        assert!(Instant::now() < until, "{what}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "needs root, sshd and dockerd"]
fn docker_answers_through_it_and_is_there_again() {
    docker_answers(Server::start(""));
    docker_answers(Server::start("").one_each());
}

fn docker_answers(mut server: Server) {
    let docker = Daemon::start(&[]);
    let address = format!("ssh://far{}", docker.socket().display());
    let (remote, told) = server.connect(&address);
    assert_eq!(settled(&told), State::Connected);
    let ours = Engine::connect(remote.docker()).unwrap().id().unwrap();
    assert_eq!(
        ours,
        Engine::connect(&docker.socket()).unwrap().id().unwrap()
    );
    // Nobody else may use it.
    for path in [remote.docker(), remote.docker().parent().unwrap()] {
        let mode = fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "{}", path.display());
    }
    // Asked while all is well, it stays as it is.
    remote.look();
    assert!(told.recv_timeout(Duration::from_millis(500)).is_err());

    server.fall();
    assert!(matches!(settled(&told), State::Away(_)));
    server.wake();
    remote.look();
    eventually("connected again", || {
        remote.look();
        remote.state() == State::Connected
    });
    Engine::connect(remote.docker()).unwrap();

    // It ends with whoever wanted it, and leaves nothing.
    drop(remote);
    eventually("nothing is left", || server.left().is_empty());
    let log = fs::read_to_string(server.path("sshd.log")).unwrap();
    // Not the "Read error" that a killed `ssh` is to it.
    let has_error = log.lines().any(|line| line.starts_with("error"));
    assert!(!has_error, "{log}");
}

#[test]
#[ignore = "needs root and sshd"]
fn a_server_is_trusted_only_by_the_user() {
    let server = Server::start("");
    let is_asked = |address: &str| {
        let state = server.comes_to(address);
        matches!(&state, State::Asking(question) if matches!(question.about, About::Key(_)))
    };
    // Also where the settings say that any will do, for the server or for one on the way.
    for lax in [
        "",
        "StrictHostKeyChecking no",
        "StrictHostKeyChecking accept-new",
    ] {
        fs::write(server.path("known_hosts"), "").unwrap();
        server.settings(lax);
        assert!(is_asked("ssh://far"), "{lax}");
        let jump = format!("{lax}\nHost inside\nHostName 127.0.0.1\nProxyJump way");
        server.settings(&jump);
        assert!(is_asked("ssh://inside"), "{lax}, on the way");
        assert_eq!(server.known(), "", "{lax}");
    }
    // Who said that nothing may be asked is not asked.
    fs::write(server.path("known_hosts"), "").unwrap();
    server.settings("BatchMode yes\nStrictHostKeyChecking no");
    assert_eq!(server.comes_to("ssh://far"), State::Stuck(Stuck::Unknown));
}

#[test]
#[ignore = "needs root, sshd and dockerd"]
fn a_server_behind_another_is_reached() {
    let docker = Daemon::start(&[]);
    let server = Server::start("");
    server.settings(&format!(
        "Host inside\nHostName 127.0.0.1\nPort {}\nUser root\nIdentityFile {}\n\
         UserKnownHostsFile {}\nProxyJump way",
        server.port,
        server.path("user"),
        server.path("known_hosts"),
    ));
    let address = format!("ssh://inside{}", docker.socket().display());
    assert_eq!(server.comes_to(&address), State::Connected);
}

#[test]
#[ignore = "needs root, sshd and dockerd"]
fn what_the_user_has_for_a_shell_does_not_end_it() {
    let docker = Daemon::start(&[]);
    let server = Server::start("");
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let taken = taken.local_addr().unwrap().port();
    let own = server.path("own");
    server.settings(&format!(
        "LocalForward {taken} 127.0.0.1:1\nExitOnForwardFailure yes\nRemoteCommand false\n\
         RequestTTY yes\nControlMaster auto\nControlPath {own}\nControlPersist yes\n\
         ForwardAgent yes\nLogLevel DEBUG"
    ));
    let address = format!("ssh://far{}", docker.socket().display());
    assert_eq!(server.comes_to(&address), State::Connected);
    assert!(!PathBuf::from(own).exists());
}

#[test]
#[ignore = "needs root and sshd"]
fn who_is_not_let_in_is_told_so() {
    let server = Server::start("");
    fs::write(server.path("user.pub"), "").unwrap();
    let refused = server.comes_to("ssh://far");
    assert!(
        matches!(refused, State::Stuck(Stuck::Refused(_))),
        "{refused:?}"
    );

    let server = Server::start("");
    assert_eq!(
        server.comes_to("ssh://far/nowhere/docker.sock"),
        State::Stuck(Stuck::NoDocker)
    );

    // Nobody is there.
    let mut server = Server::start("");
    server.fall();
    let away = server.comes_to("ssh://far");
    assert!(matches!(away, State::Away(_)), "{away:?}");
}

#[test]
#[ignore = "needs root and sshd"]
fn a_server_that_forwards_no_sockets_is_named() {
    let server = Server::start("AllowStreamLocalForwarding no");
    let socket = server.path("docker.sock");
    let _listener = UnixListener::bind(&socket).unwrap();
    let stuck = server.comes_to(&format!("ssh://far{socket}"));
    let State::Stuck(Stuck::Other(why)) = stuck else {
        panic!("{stuck:?}");
    };
    assert!(why.contains("AllowStreamLocalForwarding"), "{why}");
}

/// Whatever runs there in the place of the script, such as on a server that was taken over.
#[test]
#[ignore = "needs root and sshd"]
fn what_a_server_says_is_not_believed() {
    let says = |what: &str| {
        let server = Server::start(&format!("ForceCommand {what}"));
        let state = server.comes_to("ssh://far");
        assert!(server.sshd.is_some());
        state
    };
    for path in ["/run/${HOME}/x", "/x:/y", "/%h/x", "relative", "/a b"] {
        let state = says(&format!("echo 'hidecore socket {path}'; sleep 5"));
        let State::Stuck(Stuck::Other(why)) = state else {
            panic!("{path}: {state:?}");
        };
        assert!(why.contains("odd path"), "{why}");
    }
    // A line that never ends, and one with marks in it.
    let endless = says("yes | tr -d '\\n'");
    assert!(matches!(endless, State::Away(_)), "{endless:?}");
    let State::Stuck(Stuck::Denied(path)) = says("printf 'hidecore denied /x\\033[2J\\n'; sleep 5")
    else {
        panic!("another state");
    };
    assert_eq!(path, "/x<U+001B>[2J");
}

/// An engine that takes a question and never answers, behind a connection that lives.
#[test]
#[ignore = "needs root and sshd"]
fn an_engine_that_falls_silent_is_noticed() {
    let server = Server::start("");
    let socket = server.path("docker.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let (silence, silent) = mpsc::channel::<()>();
    thread::spawn(move || {
        let mut kept = Vec::new();
        for client in listener.incoming() {
            let mut client = client.unwrap();
            let _ = client.read(&mut [0; 1024]);
            if silent.try_recv() == Err(mpsc::TryRecvError::Empty) {
                let _ = client.write_all(b"HTTP/1.1 200 OK\r\n\r\nOK");
            } else {
                kept.push(client);
            }
        }
    });
    let (remote, told) = server.connect(&format!("ssh://far{socket}"));
    assert_eq!(settled(&told), State::Connected);
    drop(silence);
    let asked = Instant::now();
    remote.look();
    assert!(matches!(settled(&told), State::Away(_)));
    assert!(asked.elapsed() < Duration::from_secs(6));
}

#[test]
#[ignore = "needs root, sshd and dockerd"]
fn the_lists_stay_when_the_server_goes() {
    lists_stay(Server::start(""));
    lists_stay(Server::start("").one_each());
}

fn lists_stay(mut server: Server) {
    let docker = Daemon::start(&[]);
    docker.docker(&["volume", "create", "kept"]);
    let live = server.live(&docker.socket().display().to_string());
    let volumes = |live: &Live| {
        let volumes = &live.snapshot().volumes;
        volumes
            .iter()
            .map(|one| one.name.clone())
            .collect::<Vec<_>>()
    };
    let far = |live: &Live| live.snapshot().far.unwrap();
    eventually("the lists", || volumes(&live) == ["kept"]);
    assert_eq!((far(&live).name.as_str(), far(&live).seen), ("nas", None));

    server.fall();
    eventually("it is away", || {
        matches!(far(&live).connection, State::Away(_))
    });
    assert!(far(&live).seen.is_some() && live.snapshot().engine.is_none());
    assert_eq!(volumes(&live), ["kept"]);
    docker.docker(&["volume", "create", "newer"]);
    server.wake();
    live.look();
    eventually("the lists, read again", || {
        live.look();
        volumes(&live) == ["kept", "newer"]
    });
    assert_eq!(far(&live).seen, None);
    drop(live);
    eventually("nothing is left", || server.left().is_empty());
}

#[test]
#[ignore = "needs root, sshd and dockerd"]
fn what_containers_use_on_a_server() {
    containers_use(Server::start(""));
    containers_use(Server::start("").one_each());
}

fn containers_use(mut server: Server) {
    let docker = Daemon::start(&[]);
    docker.have(BUSYBOX);
    for number in 0..10 {
        let name = format!("one-{number}");
        docker.docker(&[
            "run", "--detach", "--name", &name, "--init", BUSYBOX, "sleep", "1000",
        ]);
    }
    let live = server.live(&docker.socket().display().to_string());
    let (tell, told) = mpsc::channel();
    let looking = live.activity(move |sample| tell.send(sample).unwrap());
    let next = || told.recv_timeout(PATIENCE).unwrap();
    let first = next();
    assert!(first.begins && first.loads.len() == 10, "{first:?}");
    assert!(first.processors > 0 && first.memory > 0);
    // They would be of this computer.
    assert!(first.vm.is_none() && first.inside.is_none() && first.machines.is_empty());
    let begun = Instant::now();
    assert!(!next().begins);
    assert!(
        begun.elapsed() > Duration::from_secs(4),
        "it looks less often"
    );

    server.fall();
    eventually("it is away", || live.snapshot().engine.is_none());
    while told.try_recv().is_ok() {}
    assert!(told.recv_timeout(Duration::from_secs(6)).is_err());
    server.wake();
    live.look();
    let first = next();
    assert!(first.begins && first.loads.len() == 10, "{first:?}");
    drop(looking);
    drop(live);
    eventually("nothing is left", || server.left().is_empty());
}

#[test]
#[ignore = "needs root and sshd"]
fn an_engine_without_a_history_of_builds_says_so() {
    let server = Server::start("");
    let socket = server.path("podman.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let versions = Arc::new(AtomicU16::new(0));
    let asked = versions.clone();
    thread::spawn(move || {
        for client in listener.incoming() {
            let mut client = client.unwrap();
            let asked = asked.clone();
            thread::spawn(move || {
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    client.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap();
                let answer = if request.contains("/version") {
                    asked.fetch_add(1, Ordering::SeqCst);
                    r#"200 OK\r\n\r\n{"ApiVersion":"1.41"}"#
                } else if request.contains("/events") {
                    client.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
                    thread::sleep(PATIENCE);
                    return;
                } else if request.contains("/grpc") {
                    r#"404 Not Found\r\n\r\n{"message":"no"}"#
                } else if request.contains("/volumes") {
                    r#"200 OK\r\n\r\n{"Volumes":[]}"#
                } else {
                    r"200 OK\r\n\r\n[]"
                };
                let answer = answer.replace(r"\r\n", "\r\n");
                let _ = write!(client, "HTTP/1.1 {answer}");
            });
        }
    });
    let live = server.live(&socket);
    eventually("the lists and the word about builds", || {
        let now = live.snapshot();
        now.loaded && now.no_builds
    });
    // The three that begin together may each ask. Later ones know.
    let before = versions.load(Ordering::SeqCst);
    assert!(before <= 3, "{before}");
    let (tell, told) = mpsc::channel();
    live.docker(
        |engine| engine.get("/networks", &[]),
        move |done| {
            tell.send(done).unwrap();
        },
    );
    told.recv_timeout(PATIENCE).unwrap().unwrap();
    assert_eq!(versions.load(Ordering::SeqCst), before);
}

/// Asks for something, and waits for how it went.
fn ask(live: &Live, action: Action) -> std::io::Result<()> {
    let (tell, told) = mpsc::channel();
    live.act(action, move |done| tell.send(done).unwrap());
    told.recv_timeout(Duration::from_secs(60)).unwrap()
}

#[test]
fn a_lost_connection_is_named() {
    use std::io::{Error, ErrorKind};

    let said = |computer, error| crate::live::lost(computer, error).to_string();
    let ended = || Error::from(ErrorKind::UnexpectedEof);
    assert!(said(Some("nas"), ended()).contains("connection to nas was lost"));
    assert_eq!(said(None, ended()), ended().to_string());
    let refused = Error::new(ErrorKind::ConnectionRefused, "no engine answers");
    assert_eq!(said(Some("nas"), refused), "there is no connection to nas");
    // What may have been done is not said to be lost.
    let unknown = said(Some("nas"), crate::answer::unknown(ended()));
    assert!(unknown.contains("may have done it"), "{unknown}");
}

#[test]
#[ignore = "needs root, sshd and dockerd"]
fn what_is_asked_for_a_computer_is_done_there() {
    is_done_there(Server::start(""));
    is_done_there(Server::start("").one_each());
}

fn is_done_there(mut server: Server) {
    let docker = Daemon::start(&[]);
    for name in ["one", "two", "three", "four"] {
        docker.docker(&["volume", "create", name]);
    }
    let address = format!("ssh://far{}", docker.socket().display());
    let address = Address::parse(&address).unwrap();
    let live = Live::far_at("nas", address, server.place(), || {}).unwrap();
    let connection = |live: &Live| live.snapshot().far.unwrap().connection;
    // Before it is there, nothing is asked, and nothing waits to be.
    let early = ask(&live, Action::RemoveVolume("one".to_owned())).unwrap_err();
    assert!(
        early.to_string().contains("no connection to nas"),
        "{early}"
    );
    eventually("the lists", || live.snapshot().volumes.len() == 4);

    ask(&live, Action::RemoveVolume("one".to_owned())).unwrap();
    eventually("the list has it", || live.snapshot().volumes.len() == 3);
    // What is hideCore's own is not Docker's there.
    for own in [
        Action::StopEngine,
        Action::DeleteMachine("dev".to_owned()),
        Action::OpenShell(crate::shell::Place::Machine("dev".to_owned())),
    ] {
        let refused = ask(&live, own).unwrap_err();
        assert!(refused.to_string().contains("only its Docker"), "{refused}");
    }

    // What is under way is done to its end, also when nobody looks at that computer any more.
    let (tell, told) = mpsc::channel();
    let (go, wait) = mpsc::channel::<()>();
    live.docker(
        move |engine| {
            engine.delete("/volumes/two", &[])?;
            wait.recv().unwrap();
            engine.delete("/volumes/three", &[])
        },
        move |done| tell.send(done).unwrap(),
    );
    eventually("the first half", || docker.volumes() == ["four", "three"]);
    drop(live);
    std::thread::sleep(Duration::from_millis(500));
    go.send(()).unwrap();
    told.recv_timeout(Duration::from_secs(60)).unwrap().unwrap();
    assert_eq!(docker.volumes(), ["four"]);
    eventually("nothing is left", || server.left().is_empty());

    // An answer that was lost is not asked for again, and nobody says that nothing was done.
    let address = format!("ssh://far{}", docker.socket().display());
    let address = Address::parse(&address).unwrap();
    let live = Live::far_at("nas", address, server.place(), || {}).unwrap();
    eventually("it is there again", || {
        connection(&live) == State::Connected
    });
    docker.image("waits", "x");
    let (tell, told) = mpsc::channel();
    live.docker(
        |engine| {
            let container = serde_json::json!({ "Image": "waits", "Cmd": ["x"] });
            let made = engine.post("/containers/create", &[], Payload::Json(&container))?;
            let id = made["Id"].as_str().unwrap();
            // It never comes: the container does not run.
            let path = format!("/containers/{id}/wait");
            engine.post(&path, &[("condition", "next-exit")], Payload::Nothing)
        },
        move |done| tell.send(done).unwrap(),
    );
    std::thread::sleep(Duration::from_secs(1));
    server.fall();
    let lost = told.recv_timeout(Duration::from_secs(60)).unwrap();
    let lost = lost.unwrap_err().to_string();
    assert!(lost.contains("may have done it all the same"), "{lost}");
    eventually("it is away", || matches!(connection(&live), State::Away(_)));
    let late = ask(&live, Action::RemoveVolume("four".to_owned())).unwrap_err();
    assert!(late.to_string().contains("no connection to nas"), "{late}");
    assert_eq!(docker.volumes(), ["four"]);
}

#[test]
fn what_a_killed_program_left_goes_with_the_next() {
    let folder = tempfile::tempdir().unwrap();
    let within = folder.path().join("remote");
    let mut gone = Command::new("true").spawn().unwrap();
    gone.wait().unwrap();
    let ours = format!("{}-7", std::process::id());
    for name in [&format!("{}-0", gone.id()), &ours, "something else"] {
        fs::create_dir_all(within.join(name)).unwrap();
    }
    let place = Place::by(&within, Vec::new()).unwrap();
    assert!(!within.join(format!("{}-0", gone.id())).exists());
    assert!(within.join(&ours).exists() && within.join("something else").exists());
    let docker = place.docker();
    drop(place);
    assert!(!docker.parent().unwrap().exists());
}

/// Everything that is asked on the way to a server, and what comes of the answers.
struct Asked {
    remote: Remote,
    told: Receiver<State>,
}

impl Server {
    /// With a connection of its own that is asked for in the window.
    fn asks(&self, address: &str) -> Asked {
        let (remote, told) = self.connect(address);
        Asked { remote, told }
    }

    /// Has the user's key ask for `passphrase`.
    fn lock(&self, passphrase: &str) {
        let key = self.path("user");
        run(
            "ssh-keygen",
            &["-q", "-p", "-P", "", "-N", passphrase, "-f", &key],
        );
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path("sshd.log")).unwrap_or_default()
    }
}

impl Asked {
    fn question(&self) -> Question {
        match settled(&self.told) {
            State::Asking(question) => question,
            state => panic!("no question, but {state:?}"),
        }
    }

    fn says(&self, question: &Question, text: &str) {
        self.remote.answer(question.id, Answer::typed(text));
    }
}

fn words(question: &Question) -> &str {
    match &question.about {
        About::Secret(words) => words,
        about => panic!("another question: {about:?}"),
    }
}

#[test]
#[ignore = "needs root, sshd and dockerd"]
fn an_unknown_server_is_asked_about_with_its_key() {
    let docker = Daemon::start(&[]);
    let server = Server::start("");
    let address = format!("ssh://far{}", docker.socket().display());
    // Also where the settings say that any will do.
    server.settings("StrictHostKeyChecking no\nFingerprintHash md5\nVisualHostKey yes");
    fs::write(server.path("known_hosts"), "").unwrap();
    let shown = Command::new("ssh-keygen")
        .args(["-l", "-f", &server.path("host.pub")])
        .output()
        .unwrap();
    let shown = String::from_utf8(shown.stdout).unwrap();
    let asked = server.asks(&address);
    let question = asked.question();
    let About::Key(key) = &question.about else {
        panic!("{question:?}");
    };
    assert!(shown.contains(&key.fingerprint), "{shown}: {key:?}");
    assert!(key.server.contains(&server.port.to_string()), "{key:?}");
    assert_eq!(key.kind, "ED25519");
    // An answer to another question is none to this one.
    asked.remote.answer(question.id + 1, Answer::yes());
    asked.remote.close(question.id + 1);
    assert!(asked.told.recv_timeout(Duration::from_millis(500)).is_err());
    asked.remote.answer(question.id, Answer::yes());
    assert_eq!(settled(&asked.told), State::Connected);
    // `ssh` wrote it down, so nobody is asked again.
    assert!(!server.known().is_empty());
    drop(asked);
    assert_eq!(server.comes_to(&address), State::Connected);
}

#[test]
#[ignore = "needs root and sshd"]
fn a_question_that_is_closed_ends_it() {
    let server = Server::start("");
    server.lock("a passphrase");
    let asked = server.asks("ssh://far");
    let question = asked.question();
    assert!(
        words(&question).contains("passphrase for key"),
        "{question:?}"
    );
    asked.remote.close(question.id);
    assert_eq!(settled(&asked.told), State::Stuck(Stuck::Closed));
    // Looked at again, nobody is asked; only when the user says so.
    asked.remote.look();
    assert!(asked.told.recv_timeout(Duration::from_secs(2)).is_err());
    asked.remote.again();
    let next = asked.question();
    assert!(next.id > question.id && !next.again);

    // Whoever leaves takes the question along, and `ssh` too.
    let left = server.left();
    assert_eq!(left.len(), 1);
    drop(asked);
    eventually("nothing is left", || server.left().is_empty());

    fs::write(server.path("known_hosts"), "").unwrap();
    let asked = server.asks("ssh://far");
    let question = asked.question();
    asked.remote.close(question.id);
    assert_eq!(settled(&asked.told), State::Stuck(Stuck::Closed));
    assert_eq!(server.known(), "");
}

/// The programs that run now, and all that they were started with.
fn programs() -> Vec<(PathBuf, String)> {
    let all = fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .map(|one| one.path());
    let read = |path: PathBuf| {
        let of = |name| fs::read(path.join(name)).unwrap_or_default();
        let all = [of("cmdline"), of("environ")].concat();
        (path, String::from_utf8_lossy(&all).into_owned())
    };
    all.map(read).filter(|(_, said)| !said.is_empty()).collect()
}

#[test]
#[ignore = "needs root, sshd and dockerd"]
fn a_passphrase_goes_to_ssh_and_nowhere_else() {
    let docker = Daemon::start(&[]);
    let mut server = Server::start("");
    // In two pieces, so that it is not in this program either.
    let secret = ["correct horse", "battery staple é"].join(" ");
    server.lock(&secret);
    let address = format!("ssh://far{}", docker.socket().display());
    let asked = server.asks(&address);
    let first = asked.question();
    assert!(!first.again);
    asked.says(&first, "wrong");
    let second = asked.question();
    assert!(second.again && second.id > first.id, "{second:?}");
    let (seen, stop) = (
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(AtomicBool::new(false)),
    );
    let watches = thread::spawn({
        let (seen, stop, secret) = (seen.clone(), stop.clone(), secret.clone());
        move || {
            while !stop.load(Ordering::Relaxed) {
                let found = programs()
                    .into_iter()
                    .filter(|(_, said)| said.contains(&secret));
                seen.lock().unwrap().extend(found);
            }
        }
    });
    asked.says(&second, &secret);
    assert_eq!(settled(&asked.told), State::Connected);
    stop.store(true, Ordering::Relaxed);
    watches.join().unwrap();
    assert!(seen.lock().unwrap().is_empty());
    // Nor in a file of the connection's.
    for one in fs::read_dir(asked.remote.docker().parent().unwrap()).unwrap() {
        let text = fs::read(one.unwrap().path()).unwrap_or_default();
        assert!(!String::from_utf8_lossy(&text).contains(&secret));
    }
    let questions = asked.remote.docker().with_file_name("questions");
    assert!(!questions.exists(), "nothing asks after the login");

    // It is not used again: when the connection is lost, the user is waited for.
    server.fall();
    let lost = settled(&asked.told);
    assert!(
        matches!(lost, State::Stuck(Stuck::Asks(Some(_)))),
        "{lost:?}"
    );
    server.wake();
    asked.remote.look();
    assert!(asked.told.recv_timeout(Duration::from_secs(3)).is_err());
    asked.remote.again();
    let third = asked.question();
    asked.says(&third, &secret);
    assert_eq!(settled(&asked.told), State::Connected);
}

#[test]
#[ignore = "needs root and sshd"]
fn a_wrong_passphrase_is_asked_for_only_so_often() {
    let server = Server::start("");
    server.lock("a passphrase");
    let asked = server.asks("ssh://far");
    loop {
        match settled(&asked.told) {
            State::Asking(question) => asked.says(&question, "wrong"),
            State::Stuck(Stuck::Refused(_)) => break,
            state => panic!("{state:?}"),
        }
    }
}

#[test]
#[ignore = "needs root and sshd"]
fn nobody_is_asked_by_a_try_that_goes_by_itself() {
    let mut server = Server::start("");
    server.fall();
    let asked = server.asks("ssh://far");
    assert!(matches!(settled(&asked.told), State::Away(_)));
    server.lock("a passphrase");
    server.wake();
    // A second later it tries again.
    let state = loop {
        match settled(&asked.told) {
            State::Away(_) => {}
            state => break state,
        }
    };
    assert_eq!(state, State::Stuck(Stuck::Asks(None)));
}

#[test]
#[ignore = "needs root and sshd"]
fn a_changed_key_is_never_asked_about() {
    let server = Server::start("");
    for settings in ["", "StrictHostKeyChecking no", "CheckHostIP yes"] {
        server.know("user.pub");
        server.settings(settings);
        let changed = server.comes_to("ssh://far");
        assert!(
            matches!(changed, State::Stuck(Stuck::Changed(_))),
            "{settings}: {changed:?}"
        );
    }
    // The name is new, and its address is known with another key.
    server.know("user.pub");
    server.settings("HostKeyAlias another\nCheckHostIP yes");
    let asked = server.asks("ssh://far");
    assert!(matches!(asked.question().about, About::Key(_)));
}

#[test]
#[ignore = "needs root, sshd and dockerd"]
fn each_computer_on_the_way_asks() {
    let docker = Daemon::start(&[]);
    let server = Server::start("");
    server.lock("a passphrase");
    fs::write(server.path("known_hosts"), "").unwrap();
    server.settings(&format!(
        "Host inside\nHostName 127.0.0.1\nHostKeyAlias inside\nPort {}\nUser root\n\
         IdentityFile {}\nUserKnownHostsFile {}\nProxyJump way",
        server.port,
        server.path("user"),
        server.path("known_hosts"),
    ));
    let asked = server.asks(&format!("ssh://inside{}", docker.socket().display()));
    let mut servers = Vec::new();
    let mut phrases = 0;
    loop {
        match settled(&asked.told) {
            State::Asking(question) => match &question.about {
                About::Key(key) => {
                    servers.push(key.server.clone());
                    asked.remote.answer(question.id, Answer::yes());
                }
                _ => {
                    phrases += 1;
                    asked.says(&question, "a passphrase");
                }
            },
            State::Connected => break,
            state => panic!("{state:?}"),
        }
    }
    assert_eq!((servers.len(), phrases), (2, 2), "{servers:?}");
    assert!(servers[1].contains("inside"), "{servers:?}");
}

/// Somebody else's program that finds the socket gets no question to the user.
#[test]
#[ignore = "needs root and sshd"]
fn only_the_ssh_of_the_connection_may_ask() {
    let server = Server::start("");
    server.lock("a passphrase");
    let asked = server.asks("ssh://far");
    let question = asked.question();
    let socket = asked.remote.docker().with_file_name("questions");
    let mode = fs::metadata(&socket).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0);
    let helper = |word: &str| {
        let mut helper = Command::new(helper());
        helper.arg("hideCore needs your password: ");
        helper.env("HIDECORE_ASKS", &socket);
        helper.env("HIDECORE_ASKS_WORD", word);
        helper.stdout(Stdio::piped()).spawn().unwrap()
    };
    // They wait for the first, and are then refused.
    let others = ["", "0123456789abcdef0123456789abcdef"].map(helper);
    asked.says(&question, "wrong");
    let next = asked.question();
    assert!(words(&next).contains("passphrase for key"), "{next:?}");
    asked.says(&next, "a passphrase");
    for other in others {
        let output = other.wait_with_output().unwrap();
        assert!(!output.status.success() && output.stdout.is_empty());
    }
    assert!(!server.log().is_empty());
}

/// The end of a question is an empty answer to `ssh`, which it would send.
#[test]
#[ignore = "needs root and sshd"]
fn what_is_closed_sends_no_password() {
    let server = Server::start("PasswordAuthentication yes\nPermitRootLogin yes\nLogLevel VERBOSE");
    fs::write(server.path("user.pub"), "").unwrap();
    let asked = server.asks("ssh://far");
    let first = asked.question();
    assert!(words(&first).contains("password"), "{first:?}");
    asked.says(&first, "wrong");
    let second = asked.question();
    asked.remote.close(second.id);
    assert_eq!(settled(&asked.told), State::Stuck(Stuck::Closed));
    // Nor does one whose computer nobody looks at any more.
    asked.remote.again();
    asked.question();
    drop(asked);
    eventually("nothing is left", || server.left().is_empty());
    thread::sleep(Duration::from_secs(1));
    let log = server.log();
    assert_eq!(log.matches("Failed password").count(), 1, "{log}");
}

/// What `socket` answers to a question with a `body`, all of it.
fn http(socket: &Path, head: &str, body: &[u8]) -> Vec<u8> {
    let mut stream = UnixStream::connect(socket).unwrap();
    let head = format!(
        "{head} HTTP/1.1\r\nHost: docker\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).unwrap();
    answer
}

/// The first number of a line of `/proc/uptime`, which is the same in a container.
fn seconds(line: &str) -> f64 {
    line.split(' ').next().unwrap().parse().unwrap()
}

fn up() -> f64 {
    seconds(&fs::read_to_string("/proc/uptime").unwrap())
}

/// The programs of the servers that carry a connection now.
fn carried() -> usize {
    let is_one = |(_, said): &(PathBuf, String)| said.contains("dial-stdio");
    programs().iter().filter(|one| is_one(one)).count()
}

#[test]
#[ignore = "needs root, sshd and dockerd"]
fn an_ssh_for_each_connection_is_used_again() {
    let docker = Daemon::start(&[]);
    docker.have(BUSYBOX);
    let server = Server::start("").one_each();
    let (remote, told) = server.connect(&format!("ssh://far{}", docker.socket().display()));
    assert_eq!(settled(&told), State::Connected);
    let ours = remote.docker();
    let logins = || server.log().matches("Accepted publickey").count();

    // One after the other, they share those that are there.
    eventually("some are ready", || logins() >= 4);
    thread::sleep(Duration::from_secs(1));
    let before = logins();
    for _ in 0..40 {
        let answer = http(ours, "GET /_ping", b"");
        assert!(answer.starts_with(b"HTTP/1.1 200") && answer.ends_with(b"OK"));
    }
    assert!(logins() <= before + 4, "{before}, then {}", logins());

    // Many at once get as many as they need, and all have their own answers.
    let all: Vec<_> = (0..20)
        .map(|number| {
            let ours = ours.to_owned();
            thread::spawn(move || {
                let head = format!("GET /containers/no-{number}/json");
                let answer = String::from_utf8(http(&ours, &head, b"")).unwrap();
                assert!(answer.contains(&format!("no-{number}\"")), "{answer}");
            })
        })
        .collect();
    all.into_iter().for_each(|one| one.join().unwrap());

    // A body and an answer of some size, both whole. The word that ends a connection begins
    // with a byte that is in there often.
    let bytes: Vec<u8> = (0..12_000_000u32)
        .map(|at| match at % 7 {
            0 => 0xff,
            _ => (at.wrapping_mul(2_654_435_761) >> 13) as u8,
        })
        .collect();
    let mut tar = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(bytes.len() as u64);
    header.set_mode(0o644);
    tar.append_data(&mut header, "bytes", &bytes[..]).unwrap();
    let tar = tar.into_inner().unwrap();
    let made = http(ours, "POST /images/create?fromSrc=-&repo=bytes", &tar);
    assert!(String::from_utf8_lossy(&made).contains("sha256:"));
    let id = docker.docker(&["create", "bytes", "x"]);
    let head = format!("GET /containers/{}/archive?path=/bytes", id.trim());
    let got = http(ours, &head, b"");
    assert!(got.windows(4096).any(|part| part == &bytes[..4096]));
    assert!(
        got.windows(4096)
            .any(|part| part == &bytes[bytes.len() - 4096..])
    );
    assert!(got.len() > bytes.len());

    // A log is there as soon as it is said, and whoever leaves it ends it over there.
    docker.docker(&[
        "run",
        "--detach",
        "--name",
        "says",
        "--init",
        BUSYBOX,
        "sh",
        "-c",
        "while :; do echo at $(cat /proc/uptime); sleep 1; done",
    ]);
    // Those before it end over there a moment after they do here.
    eventually("the others ended", || carried() == 0);
    let mut log = UnixStream::connect(ours).unwrap();
    log.write_all(
        b"GET /containers/says/logs?follow=1&stdout=1&tail=0 HTTP/1.1\r\nHost: docker\r\n\r\n",
    )
    .unwrap();
    let mut said = Vec::new();
    let mut late = Vec::new();
    while late.len() < 3 {
        let mut piece = [0; 4096];
        let read = log.read(&mut piece).unwrap();
        said.extend_from_slice(&piece[..read]);
        let text = String::from_utf8_lossy(&piece[..read]).into_owned();
        if let Some(line) = text.lines().find(|line| line.contains("at ")) {
            late.push(up() - seconds(line.split_once("at ").unwrap().1));
        }
    }
    assert!(late.iter().all(|late| *late < 0.5), "{late:?}");
    assert_eq!(carried(), 1);
    drop(log);
    eventually("nobody reads it there", || carried() == 0);

    // All of them end with it, also one that is in use.
    let mut events = UnixStream::connect(ours).unwrap();
    events
        .write_all(b"GET /events HTTP/1.1\r\nHost: docker\r\n\r\n")
        .unwrap();
    let _ = events.read(&mut [0; 512]).unwrap();
    drop(remote);
    let mut rest = Vec::new();
    let _ = events.read_to_end(&mut rest);
    eventually("nothing is left", || server.left().is_empty());
    eventually("nothing runs there", || carried() == 0);
}

#[test]
#[ignore = "needs root, sshd and dockerd"]
fn what_each_login_would_ask_is_not_asked_once() {
    let docker = Daemon::start(&[]);
    let address = format!("ssh://far{}", docker.socket().display());
    let server = Server::start("PasswordAuthentication yes\nPermitRootLogin yes\nLogLevel VERBOSE")
        .one_each();
    // Its key is asked about as ever, and only once.
    fs::write(server.path("known_hosts"), "").unwrap();
    let asked = server.asks(&address);
    let question = asked.question();
    assert!(matches!(question.about, About::Key(_)), "{question:?}");
    asked.remote.answer(question.id, Answer::yes());
    assert_eq!(settled(&asked.told), State::Connected);
    drop(asked);

    // A password, and a passphrase.
    let key = fs::read(server.path("user.pub")).unwrap();
    fs::write(server.path("user.pub"), "").unwrap();
    let each = State::Stuck(Stuck::AsksEachTime);
    assert_eq!(server.comes_to(&address), each);
    assert!(
        !server.log().contains("Failed password"),
        "{}",
        server.log()
    );
    fs::write(server.path("user.pub"), key).unwrap();
    server.lock("a passphrase");
    assert_eq!(server.comes_to(&address), each);
}

#[test]
#[ignore = "needs root and sshd"]
fn a_server_without_the_command_is_named() {
    let folder = tempfile::tempdir().unwrap();
    for tool in ["sh", "id", "cat"] {
        let tools = [Path::new("/usr/bin"), Path::new("/bin")];
        let tool = tools
            .iter()
            .map(|one| one.join(tool))
            .find(|one| one.exists())
            .unwrap();
        let name = folder.path().join(tool.file_name().unwrap());
        std::os::unix::fs::symlink(tool, name).unwrap();
    }
    let only = format!("ForceCommand PATH={} sh", folder.path().display());
    let server = Server::start(&only).one_each();
    let socket = server.path("docker.sock");
    let _listener = UnixListener::bind(&socket).unwrap();
    let stuck = server.comes_to(&format!("ssh://far{socket}"));
    assert_eq!(stuck, State::Stuck(Stuck::NoCommand));
}
