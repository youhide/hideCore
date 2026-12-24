//! With a real `sshd`, and a `dockerd` behind it where one is needed. They need Linux and
//! root: `scripts/check-docker-client.sh remote`.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use super::keep::Remote;
use super::tunnel::Place;
use super::{Address, State, Stuck};
use crate::docker::{Engine, Payload};
use crate::live::{Action, Live};
use crate::testing::Daemon;

const PATIENCE: Duration = Duration::from_secs(30);

/// Another computer, which is this one, and the settings of the user that goes there.
struct Server {
    folder: tempfile::TempDir,
    sshd: Option<Child>,
    port: u16,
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
             PidFile none\nStrictModes no\nPasswordAuthentication no\nUsePAM no\n\
             PermitRootLogin prohibit-password\n{more}\n",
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

    fn connect(&self, address: &str) -> (Remote, Receiver<State>) {
        let place = Place::by(
            &self.folder.path().join("run"),
            vec![self.path("ssh_config").into()],
        );
        let (tell, told) = mpsc::channel();
        let address = Address::parse(address).unwrap();
        let remote = Remote::at(address, place.unwrap(), move |state| {
            let _ = tell.send(state);
        });
        (remote.unwrap(), told)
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
    let docker = Daemon::start(&[]);
    let mut server = Server::start("");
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
    assert!(!log.contains("error"), "{log}");
}

#[test]
#[ignore = "needs root and sshd"]
fn a_server_is_trusted_only_by_the_user() {
    let server = Server::start("");
    let unknown = State::Stuck(Stuck::Unknown);
    // Also where the settings say that any will do, for the server or for one on the way.
    for lax in [
        "",
        "StrictHostKeyChecking no",
        "StrictHostKeyChecking accept-new",
    ] {
        fs::write(server.path("known_hosts"), "").unwrap();
        server.settings(lax);
        assert_eq!(server.comes_to("ssh://far"), unknown, "{lax}");
        let jump = format!("{lax}\nHost inside\nHostName 127.0.0.1\nProxyJump way");
        server.settings(&jump);
        assert_eq!(
            server.comes_to("ssh://inside"),
            unknown,
            "{lax}, on the way"
        );
        assert_eq!(server.known(), "", "{lax}");
    }
    // Another key than the last time.
    server.know("user.pub");
    server.settings("StrictHostKeyChecking no");
    let changed = server.comes_to("ssh://far");
    assert!(
        matches!(changed, State::Stuck(Stuck::Changed(_))),
        "{changed:?}"
    );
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
    let docker = Daemon::start(&[]);
    docker.docker(&["volume", "create", "kept"]);
    let mut server = Server::start("");
    let place = Place::by(
        &server.folder.path().join("run"),
        vec![server.path("ssh_config").into()],
    );
    let address = format!("ssh://far{}", docker.socket().display());
    let live = Live::far_at(
        "nas",
        Address::parse(&address).unwrap(),
        place.unwrap(),
        || {},
    );
    let live = live.unwrap();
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
    let docker = Daemon::start(&[]);
    for name in ["one", "two", "three", "four"] {
        docker.docker(&["volume", "create", name]);
    }
    let mut server = Server::start("");
    let place = Place::by(
        &server.folder.path().join("run"),
        vec![server.path("ssh_config").into()],
    );
    let address = format!("ssh://far{}", docker.socket().display());
    let address = Address::parse(&address).unwrap();
    let live = Live::far_at("nas", address, place.unwrap(), || {}).unwrap();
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
    let place = Place::by(
        &server.folder.path().join("run"),
        vec![server.path("ssh_config").into()],
    );
    let address = format!("ssh://far{}", docker.socket().display());
    let address = Address::parse(&address).unwrap();
    let live = Live::far_at("nas", address, place.unwrap(), || {}).unwrap();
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
