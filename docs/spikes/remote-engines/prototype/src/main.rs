//! A prototype, to be thrown away: hideCore's live picture (`live.rs`, as it is) over a
//! Unix socket that the user's own `ssh` forwards, and what keeps that `ssh` going.
//!
//! ```text
//! prototype first HOST                     until the lists are there, and what an act costs
//! prototype follow HOST SECONDS            every change of the connection, with its time
//! prototype look SOCKET SECONDS             what the lists have, and the memory they take
//! prototype serve HOST                     hideCore's sockets in ~/.hidecore, for the app
//! ```
//!
//! A daemon that only pretends stands for the engine's state, which `live.rs` asks for.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use hidecore_client::live::{Action, Live, Sockets};
use hidecore_client::testing::FakeDaemon;
use hidecore_core::model::EngineState;
use hidecore_core::paths::Paths;

/// The far side's socket, unless REMOTE says another.
const REMOTE: &str = "/var/run/docker.sock";
/// Silence for this long is asked about, and twice without an answer is the end.
const ALIVE: (&str, &str) = ("ServerAliveInterval=5", "ServerAliveCountMax=2");
const RETRY: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(60));

fn remote() -> String {
    std::env::var("REMOTE").unwrap_or_else(|_| REMOTE.into())
}

struct Tunnel {
    ssh: Child,
    said: Arc<Mutex<String>>,
}

impl Tunnel {
    /// Returns once Docker answers through it, or with why it does not.
    fn open(host: &str, socket: &Path) -> io::Result<Self> {
        let _ = std::fs::remove_file(socket);
        let mut ssh = Command::new("ssh")
            .args(["-N", "-T", "-o", ALIVE.0, "-o", ALIVE.1])
            .args(["-o", "ConnectTimeout=10", "-o", "ExitOnForwardFailure=yes"])
            // Nothing else of the user's configuration for this host is ours to open.
            .args(["-o", "ControlMaster=no", "-o", "ControlPath=none"])
            .args(["-o", "ForwardAgent=no", "-o", "PermitLocalCommand=no"])
            .arg("-L")
            .arg(format!("{}:{}", socket.display(), remote()))
            // A name that begins with a dash is a host, never an option.
            .args(["--", host])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        let said = Arc::new(Mutex::new(String::new()));
        let (hear, errors) = (said.clone(), ssh.stderr.take().expect("piped"));
        thread::spawn(move || {
            for line in BufReader::new(errors).lines().map_while(Result::ok) {
                eprintln!("  ssh: {line}");
                *hear.lock().unwrap() = line;
            }
        });
        let mut tunnel = Self { ssh, said };
        while !socket.exists() {
            if tunnel.ssh.try_wait()?.is_some() {
                thread::sleep(Duration::from_millis(20));
                return Err(io::Error::other(tunnel.said.lock().unwrap().clone()));
            }
            thread::sleep(Duration::from_millis(5));
        }
        // `ssh` listens here whether or not there is something at the other end.
        ping(socket, Duration::from_secs(10)).map_err(|error| {
            let _ = tunnel.ssh.kill();
            let _ = tunnel.ssh.wait();
            let said = tunnel.said.lock().unwrap();
            io::Error::other(format!("Docker does not answer there: {error} ({said})"))
        })?;
        Ok(tunnel)
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.ssh.kill();
        let _ = self.ssh.wait();
    }
}

fn ping(socket: &Path, patience: Duration) -> io::Result<()> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(patience))?;
    stream.write_all(b"GET /_ping HTTP/1.1\r\nHost: docker\r\nConnection: close\r\n\r\n")?;
    let mut answer = String::new();
    stream.take(4096).read_to_string(&mut answer)?;
    if answer.starts_with("HTTP/1.1 200") {
        Ok(())
    } else {
        Err(io::Error::other(format!("{:?}", answer.lines().next())))
    }
}

struct Lab {
    folder: PathBuf,
    docker: PathBuf,
}

impl Lab {
    fn new() -> Self {
        let folder = std::env::temp_dir().join(format!("remote-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let docker = folder.join("far.sock");
        Self { folder, docker }
    }

    fn sockets(&self) -> Sockets {
        Sockets {
            control: self.folder.join("control.sock"),
            watch: self.folder.join("watch.sock"),
            docker: self.folder.join("docker.sock"),
        }
    }
}

fn first(host: &str) -> io::Result<()> {
    let lab = Lab::new();
    let begun = Instant::now();
    let _tunnel = Tunnel::open(host, &lab.docker)?;
    println!(
        "connected, and Docker answers   {:>6} ms",
        begun.elapsed().as_millis()
    );
    let daemon = FakeDaemon::serve(&lab.docker, lab.sockets(), EngineState::Running);
    let (tell, changed) = mpsc::channel();
    let opened = Instant::now();
    let live = Live::start(daemon.sockets(), move || {
        let _ = tell.send(());
    });
    while !live.snapshot().loaded {
        changed
            .recv_timeout(Duration::from_secs(30))
            .expect("the lists");
    }
    let lists = live.snapshot();
    println!(
        "the four lists                  {:>6} ms   ({} containers, {} images)",
        opened.elapsed().as_millis(),
        lists.containers.len(),
        lists.images.len()
    );
    let one = lists
        .containers
        .iter()
        .find(|one| one.name == "web-1")
        .expect("web-1")
        .id
        .clone();
    for (what, action, up) in [
        ("stop", Action::StopContainer(one.clone()), false),
        ("start", Action::StartContainer(one.clone()), true),
    ] {
        let asked = Instant::now();
        let (tell, done) = mpsc::channel();
        live.act(action, move |result| tell.send(result).unwrap());
        while live
            .snapshot()
            .container(&one)
            .is_some_and(|one| one.state.is_up())
            != up
        {
            changed
                .recv_timeout(Duration::from_secs(30))
                .expect("the change");
        }
        let seen = asked.elapsed();
        done.recv().unwrap()?;
        println!("{what}: on the screen in {} ms", seen.as_millis());
    }
    let id = lists
        .containers
        .iter()
        .find(|one| one.name == "talker")
        .expect("talker")
        .id
        .clone();
    let asked = Instant::now();
    let logs = live.logs(&[(id.clone(), "talker".into())]);
    let mut first_line = None;
    loop {
        let read = logs.lines().lines.len();
        if first_line.is_none() && read > 0 {
            first_line = Some(asked.elapsed());
        }
        if read >= 10_000 {
            break;
        }
        changed
            .recv_timeout(Duration::from_secs(60))
            .expect("lines");
    }
    println!(
        "logs: the first line in {} ms, ten thousand in {} ms",
        first_line.unwrap_or_default().as_millis(),
        asked.elapsed().as_millis()
    );
    let (tell, looks) = mpsc::channel();
    let _looking = live.activity(move |sample| {
        let _ = tell.send(sample.loads.len());
    });
    let asked = Instant::now();
    let running = looks.recv_timeout(Duration::from_secs(60)).expect("a look");
    let before = Instant::now();
    looks.recv_timeout(Duration::from_secs(60)).expect("a look");
    println!(
        "activity of {running}: first numbers in {} ms, then every {} ms",
        asked.elapsed().as_millis(),
        before.elapsed().as_millis()
    );
    let _ = std::fs::remove_dir_all(&lab.folder);
    Ok(())
}

fn look(socket: &Path, seconds: u64) {
    let lab = Lab::new();
    let daemon = FakeDaemon::serve(socket, lab.sockets(), EngineState::Running);
    let live = Live::start(daemon.sockets(), || {});
    for second in 1..=seconds {
        thread::sleep(Duration::from_secs(1));
        let now = live.snapshot();
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let memory = status
            .lines()
            .find(|line| line.starts_with("VmRSS"))
            .unwrap();
        println!(
            "{second:>3} s  loaded {}  containers {:?}  problem {:?}  {memory}",
            now.loaded,
            now.containers
                .iter()
                .map(|one| one.name.chars().take(24).collect::<String>())
                .collect::<Vec<_>>(),
            now.problem,
        );
    }
    let _ = std::fs::remove_dir_all(&lab.folder);
}

/// Keeps a connection, and says each change of it.
fn keep(host: &str, socket: &Path, until: Option<Instant>, mut on: impl FnMut(&str, bool)) {
    let mut wait = RETRY.0;
    while until.is_none_or(|until| Instant::now() < until) {
        on("connecting", false);
        match Tunnel::open(host, socket) {
            Ok(mut tunnel) => {
                on("connected", true);
                let since = Instant::now();
                while tunnel.ssh.try_wait().is_ok_and(|status| status.is_none()) {
                    if until.is_some_and(|until| Instant::now() >= until) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                thread::sleep(Duration::from_millis(20));
                on(&format!("lost: {}", tunnel.said.lock().unwrap()), false);
                if since.elapsed() > RETRY.1 {
                    wait = RETRY.0;
                }
            }
            Err(error) => on(&format!("could not: {error}"), false),
        }
        on(&format!("waits {} s", wait.as_secs()), false);
        thread::sleep(wait);
        wait = (wait * 2).min(RETRY.1);
    }
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    match words[..] {
        ["first", host] => first(host),
        ["follow", host, seconds] => {
            let lab = Lab::new();
            let begun = Instant::now();
            let end = begun + Duration::from_secs(seconds.parse().expect("seconds"));
            keep(host, &lab.docker, Some(end), |state, _| {
                println!("{:>6.1} s  {state}", begun.elapsed().as_secs_f32());
            });
            Ok(())
        }
        ["look", socket, seconds] => {
            look(Path::new(socket), seconds.parse().expect("seconds"));
            Ok(())
        }
        ["serve", host] => {
            let paths = Paths::current().expect("a home folder");
            std::fs::create_dir_all(&paths.run_dir)?;
            let sockets = Sockets::of(&paths);
            for socket in [&sockets.control, &sockets.watch, &sockets.docker] {
                let _ = std::fs::remove_file(socket);
            }
            let far = paths.run_dir.join("far.sock");
            let daemon = FakeDaemon::serve(&far, sockets, EngineState::Stopped);
            keep(host, &far, None, |state, up| {
                println!("{state}");
                daemon.set(if up {
                    EngineState::Running
                } else {
                    EngineState::Stopped
                });
            });
            Ok(())
        }
        _ => {
            eprintln!(
                "prototype first HOST | follow HOST SECONDS | look SOCKET SECONDS | serve HOST"
            );
            std::process::exit(2);
        }
    }
}
