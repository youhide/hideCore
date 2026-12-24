//! Real Docker engines for tests, and hideCore's daemon in front of one.
//! They need Linux, root and `dockerd`.

use std::fs;
use std::io;
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use hidecore_core::costs::{Cost, Costs, Inside};
use hidecore_core::files::{FileReply, Place, write_message};
use hidecore_core::machine::Machine;
use hidecore_core::model::{EngineState, Status, VmUsage};
use hidecore_core::protocol::{FrameDecoder, PROTOCOL_VERSION, ServerMessage, encode};
use hidecore_guest::{places, volumes};
use serde_json::Value;

use crate::docker::Engine;
use crate::live::Sockets;

fn engine_at(docker: &Path) -> places::Engine {
    let folder = docker.parent().expect("a folder of its own");
    places::Engine {
        docker: docker.to_owned(),
        containerd: folder.join("exec/containerd/containerd.sock"),
        root: fs::File::open("/").expect("a root").into(),
        here: Path::to_path_buf,
        system: "/".into(),
        // Docker mounts its folder on itself, and nothing moves from one mount to another.
        filling: folder.join("data/filling"),
    }
}

/// A `dockerd` of the test's own.
pub struct Daemon {
    dir: tempfile::TempDir,
    process: Child,
}

impl Daemon {
    pub fn start(flags: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name).display().to_string();
        let process = Command::new("dockerd")
            .args(["--data-root", &path("data"), "--exec-root", &path("exec")])
            .args(["--pidfile", &path("pid")])
            .args(["--host", &format!("unix://{}", path("docker.sock"))])
            .args(["--bridge=none", "--iptables=false", "--ip6tables=false"])
            .args(flags)
            .stdout(Stdio::null())
            .stderr(fs::File::create(path("log")).unwrap())
            .spawn()
            .expect("dockerd is installed");
        let daemon = Self { dir, process };
        let deadline = Instant::now() + Duration::from_secs(60);
        while Engine::connect(&daemon.socket()).is_err() {
            assert!(
                Instant::now() < deadline,
                "dockerd did not start: {}",
                fs::read_to_string(daemon.dir.path().join("log")).unwrap()
            );
            thread::sleep(Duration::from_millis(100));
        }
        daemon
    }

    /// As the guest's agent sees it.
    pub fn places(&self) -> places::Engine {
        engine_at(&self.socket())
    }

    pub fn socket(&self) -> PathBuf {
        self.dir.path().join("docker.sock")
    }

    /// The `docker` command, for this engine.
    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new("docker");
        command
            .arg("--host")
            .arg(format!("unix://{}", self.socket().display()))
            .args(args);
        command
    }

    /// Runs the `docker` command, and returns what it printed.
    pub fn docker(&self, args: &[&str]) -> String {
        let output = self.command(args).output().unwrap();
        assert!(
            output.status.success(),
            "docker {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    /// Gives the engine an image of a registry. The tests of a program download it once, as
    /// a registry refuses those that ask too often.
    pub fn have(&self, image: &str) {
        static ARCHIVE: OnceLock<(String, tempfile::TempDir)> = OnceLock::new();
        let (downloaded, folder) = ARCHIVE.get_or_init(|| {
            self.docker(&["pull", "--quiet", image]);
            let folder = tempfile::tempdir().unwrap();
            let file = folder.path().join("image.tar");
            self.docker(&["save", "--output", file.to_str().unwrap(), image]);
            (image.to_owned(), folder)
        });
        assert_eq!(downloaded, image, "one image for all of them");
        let file = folder.path().join("image.tar");
        self.docker(&["load", "--quiet", "--input", file.to_str().unwrap()]);
    }

    /// A volume's files, on the disk of this machine.
    pub fn files(&self, volume: &str) -> PathBuf {
        self.dir
            .path()
            .join("data/volumes")
            .join(volume)
            .join("_data")
    }

    /// Where a volume's files are until it is whole.
    pub fn filling(&self, volume: &str) -> PathBuf {
        self.places().filling.join(volume).join("files")
    }

    /// An image with one file, made without a registry.
    pub fn image(&self, tag: &str, content: &str) {
        let context = tempfile::tempdir().unwrap();
        fs::write(context.path().join("file"), content).unwrap();
        fs::write(
            context.path().join("Dockerfile"),
            "FROM scratch\nCOPY file /\nLABEL a=b\nENV c=d\nCMD [\"/file\"]\n",
        )
        .unwrap();
        self.docker(&["build", "-q", "-t", tag, context.path().to_str().unwrap()]);
    }

    pub fn volumes(&self) -> Vec<String> {
        self.docker(&["volume", "ls", "-q"])
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // SIGTERM, so that it stops its containerd and unmounts. The shell's
        // own `kill`: not every system has the program.
        let stopped = Command::new("sh")
            .args(["-c", "kill \"$0\"", &self.process.id().to_string()])
            .status();
        if !stopped.is_ok_and(|status| status.success()) {
            let _ = self.process.kill();
        }
        let _ = self.process.wait();
    }
}

/// hideCore's daemon in front of a real `dockerd`, as far as its clients can
/// tell: the control socket, the Docker socket that wakes the VM, and the one
/// for watching, which does not. The "VM" is only a state.
pub struct FakeDaemon {
    sockets: Sockets,
    shared: Arc<Fake>,
    _dir: Option<tempfile::TempDir>,
}

struct Fake {
    docker: PathBuf,
    control: PathBuf,
    state: Mutex<EngineState>,
    news: Condvar,
    begun: Instant,
    /// Connections that count as use, since the start.
    uses: AtomicUsize,
    open: Mutex<Vec<UnixStream>>,
}

impl FakeDaemon {
    pub fn start(docker: &Daemon, state: EngineState) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let sockets = Sockets {
            control: dir.path().join("control.sock"),
            watch: dir.path().join("watch.sock"),
            docker: dir.path().join("docker.sock"),
            held: Default::default(),
        };
        let mut daemon = Self::serve(&docker.socket(), sockets, state);
        daemon._dir = Some(dir);
        daemon
    }

    /// Serves `sockets`, which must not exist yet, for the Docker engine
    /// behind `docker`.
    pub fn serve(docker: &Path, sockets: Sockets, state: EngineState) -> Self {
        let shared = Arc::new(Fake {
            docker: docker.to_path_buf(),
            control: sockets.control.clone(),
            state: Mutex::new(state),
            news: Condvar::new(),
            begun: Instant::now(),
            uses: AtomicUsize::new(0),
            open: Mutex::default(),
        });
        listen(&sockets.control, &shared, |client, fake| {
            let _ = fake.control(client);
        });
        listen(&sockets.watch, &shared, |client, fake| {
            if *fake.state.lock().unwrap() == EngineState::Running {
                fake.forward(client);
            }
        });
        listen(&sockets.docker, &shared, |client, fake| {
            fake.uses.fetch_add(1, Ordering::SeqCst);
            fake.set(EngineState::Running);
            fake.forward(client);
        });
        Self {
            sockets,
            shared,
            _dir: None,
        }
    }

    pub fn sockets(&self) -> Sockets {
        self.sockets.clone()
    }

    /// As when the VM boots, freezes or stops.
    pub fn set(&self, state: EngineState) {
        self.shared.set(state);
    }

    pub fn state(&self) -> EngineState {
        *self.shared.state.lock().unwrap()
    }

    /// How many connections would have kept the VM awake, or woken it.
    pub fn uses(&self) -> usize {
        self.shared.uses.load(Ordering::SeqCst)
    }

    /// Cuts every open connection, as when the daemon is replaced.
    pub fn cut(&self) {
        self.shared.cut();
    }
}

fn listen(
    socket: &Path,
    shared: &Arc<Fake>,
    serve: impl Fn(UnixStream, &Fake) + Copy + Send + 'static,
) {
    let listener = UnixListener::bind(socket).unwrap();
    let shared = shared.clone();
    thread::spawn(move || {
        for client in listener.incoming() {
            let (client, shared) = (client.unwrap(), shared.clone());
            shared
                .open
                .lock()
                .unwrap()
                .push(client.try_clone().unwrap());
            thread::spawn(move || {
                let end = client.try_clone().unwrap();
                serve(client, &shared);
                let _ = end.shutdown(Shutdown::Both);
            });
        }
    });
}

impl Fake {
    fn set(&self, state: EngineState) {
        let mut current = self.state.lock().unwrap();
        if *current == state {
            return;
        }
        *current = state;
        self.news.notify_all();
        drop(current);
        if state == EngineState::Stopped {
            // Docker's connections go with the VM; the daemon's stay.
            for stream in self.open.lock().unwrap().iter() {
                let control = stream.local_addr().is_ok_and(|address| {
                    address
                        .as_pathname()
                        .is_some_and(|path| path == self.control)
                });
                if !control {
                    let _ = stream.shutdown(Shutdown::Both);
                }
            }
        }
    }

    fn cut(&self) {
        for stream in self.open.lock().unwrap().drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    fn state(&self) -> EngineState {
        *self.state.lock().unwrap()
    }

    /// Where a test may put the files of machines, each in `NAME/root`.
    fn machines_folder(&self) -> PathBuf {
        self.docker.with_file_name("machines")
    }

    /// They are off, all of them.
    fn machines(&self) -> Vec<Machine> {
        let folders = fs::read_dir(self.machines_folder()).into_iter().flatten();
        let mut names: Vec<_> = folders
            .filter_map(|folder| folder.ok()?.file_name().into_string().ok())
            .collect();
        names.sort();
        let machine = |name| {
            let machine = serde_json::json!({
                "name": name, "distro": "ubuntu", "release": "26.04", "running": false,
            });
            serde_json::from_value(machine).expect("the rest has defaults")
        };
        names.into_iter().map(machine).collect()
    }

    fn files(&self, place: &Place, client: UnixStream) -> io::Result<()> {
        let engine = engine_at(&self.docker);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let opened = match place {
            Place::Machine { name } => places::machine(&self.machines_folder(), name),
            _ => runtime.block_on(engine.open(place)),
        };
        match opened {
            Ok(opened) => {
                let result = hidecore_guest::files::serve(&opened.tree, &client);
                runtime.block_on(opened.close());
                result
            }
            Err(error) => {
                let message = error.to_string();
                write_message(&mut &client, &FileReply::Error { message })
            }
        }
    }

    fn forward(&self, client: UnixStream) {
        let Ok(docker) = UnixStream::connect(&self.docker) else {
            return;
        };
        thread::scope(|scope| {
            scope.spawn(|| {
                let _ = io::copy(&mut &client, &mut &docker);
                let _ = docker.shutdown(Shutdown::Write);
            });
            let _ = io::copy(&mut &docker, &mut &client);
            let _ = client.shutdown(Shutdown::Both);
        });
    }

    fn control(&self, mut client: UnixStream) -> io::Result<()> {
        use std::io::{Read, Write};
        let mut decoder = FrameDecoder::new();
        let mut buffer = [0; 4096];
        loop {
            let read = client.read(&mut buffer)?;
            if read == 0 {
                return Ok(());
            }
            decoder.push(&buffer[..read]);
            while let Some(message) = decoder.next_message::<Value>().map_err(io::Error::other)? {
                let mut send = |message: &ServerMessage| {
                    client.write_all(&encode(message).map_err(io::Error::other)?)
                };
                match message["type"].as_str().unwrap_or_default() {
                    "hello" => send(&ServerMessage::Hello {
                        version: PROTOCOL_VERSION,
                        server: "a fake".into(),
                    })?,
                    "start" => {
                        self.set(EngineState::Running);
                        send(&ServerMessage::Done)?;
                    }
                    "stop" => {
                        self.set(EngineState::Stopped);
                        send(&ServerMessage::Done)?;
                    }
                    "watch" => {
                        let mut last = None;
                        loop {
                            let mut state = self.state.lock().unwrap();
                            while last == Some(*state) {
                                state = self.news.wait(state).unwrap();
                            }
                            last = Some(*state);
                            drop(state);
                            send(&ServerMessage::Status(
                                Status {
                                    machines: self.machines(),
                                    state: last.expect("just set"),
                                    environments: Vec::new(),
                                    domains: Some(80),
                                    https: None,
                                    lost_ports: Vec::new(),
                                    certificates: None,
                                    lacking: Vec::new(),
                                    most_files: None,
                                    kvm_refuses: false,
                                    lacks_kvm: None,
                                    compacting: false,
                                    waits: None,
                                    no_windows: None,
                                    config: Some(String::new()),
                                    vm: None,
                                    kubernetes: Default::default(),
                                }
                                .into(),
                            ))?;
                        }
                    }
                    "status" => send(&ServerMessage::Status(
                        Status {
                            machines: self.machines(),
                            state: self.state(),
                            environments: Vec::new(),
                            domains: Some(80),
                            https: None,
                            lost_ports: Vec::new(),
                            certificates: None,
                            lacking: Vec::new(),
                            most_files: None,
                            kvm_refuses: false,
                            lacks_kvm: None,
                            compacting: false,
                            waits: None,
                            no_windows: None,
                            config: Some(String::new()),
                            vm: None,
                            kubernetes: Default::default(),
                        }
                        .into(),
                    ))?,
                    // A VM that uses half a processor, with a machine that uses a quarter.
                    "costs" => {
                        let nanos = u64::try_from(self.begun.elapsed().as_nanos()).expect("small");
                        let machine = Cost {
                            memory: 100 << 20,
                            cpu: nanos / 4,
                        };
                        send(&ServerMessage::Costs(Costs {
                            vm: Some(VmUsage {
                                memory: 1 << 30,
                                cpu: nanos / 2,
                            }),
                            inside: Some(Inside {
                                total: 2 << 30,
                                free: 3 << 29,
                                machines: [("dev".to_owned(), machine)].into(),
                                ..Inside::default()
                            }),
                        }))?;
                    }
                    // What the guest's agent does, on this machine.
                    "files" if message["wake"] == true || self.state() == EngineState::Running => {
                        if message["wake"] == true {
                            self.uses.fetch_add(1, Ordering::SeqCst);
                            self.set(EngineState::Running);
                        }
                        send(&ServerMessage::Done)?;
                        let place = serde_json::from_value(message["place"].clone())?;
                        return self.files(&place, client);
                    }
                    "volume" => {
                        self.uses.fetch_add(1, Ordering::SeqCst);
                        self.set(EngineState::Running);
                        send(&ServerMessage::Done)?;
                        let job = serde_json::from_value(message["job"].clone())?;
                        let runtime = tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()?;
                        let engine = engine_at(&self.docker);
                        return runtime.block_on(volumes::serve(&engine, job, client));
                    }
                    "files" => send(&ServerMessage::Error {
                        message: "hideCore is asleep".into(),
                    })?,
                    other => send(&ServerMessage::Error {
                        message: format!("unexpected {other}"),
                    })?,
                }
            }
        }
    }
}
