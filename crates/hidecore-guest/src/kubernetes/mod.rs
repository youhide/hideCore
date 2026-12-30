//! Kubernetes (ADR 0038): k3s on the Docker that is here. It is off until the host asks for
//! it, and until then nothing of it was downloaded, runs or is on the disk.
//!
//! [`launch`] runs k3s in Docker's environment, [`door`] is what it has for Docker's socket,
//! [`clean`] takes away what it leaves in the network, and [`idle`] has it stand still while
//! nobody needs it.

mod clean;
mod door;
mod idle;
pub mod launch;

use hidecore_guest::remove::remove_all;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::net::Ipv4Addr;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use bollard::Docker;
use bollard::query_parameters::{
    InspectImageOptions, ListContainersOptions, RemoveContainerOptions, RemoveImageOptions,
};
use hidecore_core::kubernetes::{
    Cluster, Credentials, DOWNLOADING, DOWNLOADS, IMAGE, POD_LABEL, Room, STARTING, State,
    UNPACKING, VERSION,
};
use hidecore_core::machine::Progress;
use hidecore_guest::copy;
use hidecore_guest::images::Images;
use rustix::fs::syncfs;
use rustix::process::Signal;
use tokio::net::TcpStream;
use tokio::sync::{Mutex as Turn, watch};

use crate::reaper::{Spawned, reaper, signal};
use crate::{agent, environment, init, ports};

pub use idle::{Use, is_of_a_service};

/// What the node is called, and its hostname.
const NODE: &str = "hidecore";

/// The node's address, which is the engine's only: one that the network gives changes with it,
/// and the cluster would not come back.
const ADDRESS: &str = "10.41.0.1";
const LINK: &str = "hidecore-k8s";

/// Where services have their addresses, unless k3s is told otherwise.
const SERVICES: ([u8; 2], &str) = ([10, 43], "10.43.0.0/16");

/// How long a service may take to accept a connection.
const ANSWERS: Duration = Duration::from_secs(5);

/// Docker's own folder of hideCore's, as Docker's environment has it.
const HOME: &str = "/var/lib/hidecore";

/// The cluster, below it: its state, its volumes and its kubelet's.
const KEPT: &str = "/var/lib/hidecore/kubernetes";

/// The k3s of this version.
const PROGRAM: &str = VERSION;

/// Docker's socket as k3s has it, in Docker's environment.
const DOOR: &str = "/run/hidecore-kubernetes.sock";

/// In the cluster's folder, once its first start was whole and is on the disk.
const WHOLE: &str = "whole";

/// Beside that folder, once somebody was given the way to the cluster: from then on it may
/// have what is the user's, whatever is missing in it.
const GIVEN: &str = "kubernetes-given";

/// Beside it too: the images that Kubernetes brought for itself, one in a line.
const BROUGHT: &str = "kubernetes-images";

/// How long it has to answer. Seconds are usual.
const PATIENCE: Duration = Duration::from_secs(10 * 60);

/// How long kubelet has to look at the pods that there were.
const KUBELETS_TURN: Duration = Duration::from_secs(60);

/// How often k3s is started before it counts as one that does not start. Kubernetes ends itself
/// if it is not ready for its own work within 30 s, which a busy computer can take, and goes by
/// whoever runs it to start it again.
const STARTS: u32 = 3;

/// How long k3s has to end when it is told to.
const GRACE: Duration = Duration::from_secs(10);

/// The most that its log takes on the disk, twice.
const LONGEST_LOG: u64 = 8 << 20;

/// k3s's own cgroup, beside Docker's `init`. Its name ends as it does because k3s would
/// otherwise move `dockerd` and `containerd` into it, and turning it off would end them.
fn cgroup() -> PathBuf {
    Path::new(environment::CGROUPS).join("docker/kubernetes.scope")
}

/// Those that k3s may be in: its kubelet moves it into the second one.
pub fn cgroups() -> [PathBuf; 2] {
    [cgroup(), Path::new(environment::CGROUPS).join("docker/k3s")]
}

/// Where a version of k3s is, as Docker's environment has it.
fn program(version: &str) -> PathBuf {
    Path::new(HOME).join("kubernetes-program").join(version)
}

/// The same, as the agent has it.
fn here(path: impl AsRef<Path>) -> PathBuf {
    environment::kept_here(path.as_ref())
}

/// Connects to a service by its address in the cluster, and to nothing else: the engine
/// would find a way to any other address too.
pub async fn connect(address: Ipv4Addr, port: u16) -> io::Result<TcpStream> {
    let (start, range) = SERVICES;
    if !address.octets().starts_with(&start) {
        return Err(io::Error::other(format!(
            "no service has the address {address}: theirs are in {range}"
        )));
    }
    if !clean::is_linked() {
        return Err(io::Error::other("Kubernetes is off"));
    }
    match tokio::time::timeout(ANSWERS, TcpStream::connect((address, port))).await {
        Ok(Ok(stream)) => {
            stream.set_nodelay(true)?;
            Ok(stream)
        }
        // kube-proxy says so for a service without a pod.
        Ok(Err(error)) if error.kind() == io::ErrorKind::ConnectionRefused => Err(
            io::Error::other("no pod is ready for it, or nothing listens on that port in the pod"),
        ),
        Ok(Err(error)) => Err(error),
        Err(_) => Err(io::Error::other("it does not answer")),
    }
}

#[derive(Default)]
pub struct Kubernetes {
    /// Turning on, off and deleting go one after the other.
    turn: Turn<Option<Kept>>,
    state: watch::Sender<Cluster>,
    gate: Mutex<idle::Gate>,
    /// What runs, as Docker says.
    running: OnceLock<watch::Receiver<ports::Running>>,
}

/// A cluster that is kept running.
struct Kept {
    stop: watch::Sender<bool>,
    keeping: tokio::task::JoinHandle<()>,
    settings: clean::Settings,
}

impl Kubernetes {
    pub fn watch(&self) -> watch::Receiver<Cluster> {
        self.state.subscribe()
    }

    /// Goes by what runs, as Docker says.
    pub fn follow(&self, running: watch::Receiver<ports::Running>) {
        let _ = self.running.set(running);
    }

    /// Looks whether there is a cluster on the disk.
    pub fn look(&self) {
        let kept = is_there();
        self.state
            .send_if_modified(|cluster| std::mem::replace(&mut cluster.kept, kept) != kept);
    }

    fn says(&self, state: State) {
        if let State::Failed { why } = &state {
            log!("kubernetes: {why}");
        }
        self.state.send_modify(|cluster| cluster.state = state);
    }

    /// Turns the cluster on, or waits for one that is on its way. Gives up when `gone` says so,
    /// and leaves one that others turned on. One that nobody used for as long as `rests`
    /// stands still, if nothing of the user's is in it.
    pub async fn turn_on(
        self: &Arc<Self>,
        places: Vec<String>,
        rests: Option<Duration>,
        mut tell: impl FnMut(Progress),
        gone: impl Future<Output = ()>,
    ) -> io::Result<()> {
        tokio::pin!(gone);
        let mut turn = tokio::select! {
            turn = self.turn.lock() => turn,
            () = &mut gone => return Err(given_up()),
        };
        let mut state = self.watch();
        let ended = turn.as_ref().is_some_and(|kept| kept.keeping.is_finished());
        let ours = turn.is_none() || ended;
        if ours {
            *turn = None;
            self.says(State::Starting);
            let ready = tokio::select! {
                ready = prepare(&mut tell) => ready,
                () = &mut gone => Err(given_up()),
            };
            self.look();
            if let Err(error) = ready {
                leave_nothing_half().await;
                self.says(match error.kind() {
                    io::ErrorKind::Interrupted => State::Off,
                    _ => State::Failed {
                        why: error.to_string(),
                    },
                });
                return Err(error);
            }
            let (stop, stopped) = watch::channel(false);
            let settings = clean::Settings::now();
            let keeping = tokio::spawn(self.clone().keep(places, rests, stopped));
            *turn = Some(Kept {
                stop,
                keeping,
                settings,
            });
        }
        step(&mut tell, STARTING);
        let started = tokio::select! {
            started = state.wait_for(|cluster| cluster.state != State::Starting) => {
                match &started.map_err(io::Error::other)?.state {
                    State::Failed { why } => Err(io::Error::other(why.clone())),
                    _ => Ok(()),
                }
            }
            () = &mut gone => Err(given_up()),
        };
        if ours && started.is_err() {
            // Nothing is to go on by itself that did not start for who asked.
            if let Some(kept) = turn.take() {
                let failed = self.state.borrow().state.clone();
                self.end(kept).await;
                leave_nothing_half().await;
                self.look();
                if let State::Failed { .. } = failed {
                    self.state.send_modify(|cluster| cluster.state = failed);
                }
            }
        }
        started
    }

    /// Turns the cluster off, and leaves nothing of it running.
    pub async fn turn_off(&self) -> io::Result<()> {
        let mut turn = self.turn.lock().await;
        match turn.take() {
            Some(kept) => self.end(kept).await,
            None => self.says(State::Off),
        }
        Ok(())
    }

    async fn end(&self, kept: Kept) {
        let _ = kept.stop.send(true);
        let _ = kept.keeping.await;
        clear().await;
        kept.settings.put_back();
        self.says(State::Off);
    }

    /// The same, and nothing of the cluster stays on the disk.
    pub async fn delete(&self) -> io::Result<()> {
        let mut turn = self.turn.lock().await;
        if let Some(kept) = turn.take() {
            self.end(kept).await;
        }
        let removed = remove().await.and_then(|()| remove_logs());
        self.look();
        self.says(State::Off);
        removed
    }

    /// What deleting the cluster would give back.
    pub async fn room(&self) -> io::Result<Room> {
        let mut images = 0;
        for image in brought() {
            // One may have been deleted since.
            let image = docker()?
                .inspect_image(&image, None::<InspectImageOptions>)
                .await;
            let size = image.ok().and_then(|image| image.size);
            images += size.and_then(|size| u64::try_from(size).ok()).unwrap_or(0);
        }
        let on_disk = blocking(|| {
            let cluster = used_by(&here(KEPT));
            let program = used_by(&here(HOME).join("kubernetes-program"));
            Ok((cluster, program))
        });
        let (cluster, program) = on_disk.await?;
        Ok(Room {
            cluster,
            program,
            images,
        })
    }

    /// Before the engine goes: k3s ends, and what is on the disk stays as it is.
    pub fn stop_with_the_engine(&self) {
        // Whoever turns it on or off at this moment has the turn, and loses.
        if let Ok(mut turn) = self.turn.try_lock()
            && let Some(kept) = turn.take()
        {
            let _ = kept.stop.send(true);
        }
        self.may_be_still(false);
        end_k3s();
    }

    /// By what the user reaches the cluster. From now on it may have what is theirs.
    pub fn credentials(&self) -> io::Result<Credentials> {
        if self.state.borrow().state != State::On {
            return Err(io::Error::other("Kubernetes is not on"));
        }
        let text = fs::read_to_string(here(KEPT).join("rancher/kubeconfig"))?;
        let credentials = Credentials::of(&text)
            .ok_or_else(|| io::Error::other("k3s wrote no kubeconfig that can be read"))?;
        if !here(KEPT).join(WHOLE).exists() {
            return Err(io::Error::other("the cluster is not whole yet"));
        }
        mark(&here(HOME).join(GIVEN))?;
        Ok(credentials)
    }

    /// Keeps k3s running until it is told to stop, or does not start.
    async fn keep(
        self: Arc<Self>,
        places: Vec<String>,
        rests: Option<Duration>,
        mut stop: watch::Receiver<bool>,
    ) {
        let mut turns = STARTS;
        loop {
            let run = async {
                let engine = agent::engine().await?;
                let mut k3s = K3s::start(engine, places.clone()).await?;
                let ready = tokio::select! {
                    ready = ready() => ready,
                    why = &mut k3s.ended => return Err(io::Error::other(why.unwrap_or_default())),
                };
                if ready.is_err() {
                    // It had all the time that there is, and would only take as much again.
                    turns = 1;
                }
                ready?;
                blocking(|| made_whole(&here(KEPT))).await?;
                self.look();
                self.may_be_still(true);
                self.says(State::On);
                // One that started has more turns: the engine may have started again under it.
                turns = 5;
                let why = tokio::select! {
                    why = &mut k3s.ended => why.unwrap_or_default(),
                    never = self.rest(rests) => match never {},
                };
                Err::<(), _>(io::Error::other(why))
            };
            let ended = tokio::select! {
                ended = run => ended.err(),
                () = async { drop(stop.wait_for(|stop| *stop).await) } => None,
            };
            let this = self.clone();
            let end = move || {
                this.may_be_still(false);
                end_k3s();
            };
            let _ = tokio::task::spawn_blocking(end).await;
            let Some(why) = ended.map(|error| error.to_string()) else {
                return;
            };
            turns -= 1;
            if turns == 0 {
                self.says(State::Failed { why });
                return;
            }
            log!("kubernetes: k3s ended, and starts again: {why}");
            self.says(State::Starting);
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

fn given_up() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "given up")
}

fn step(tell: &mut impl FnMut(Progress), text: &str) {
    tell(Progress::Step {
        text: text.to_owned(),
    });
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}

fn remove_file(file: &Path) -> io::Result<()> {
    match fs::remove_file(file) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Refuses a folder with anything mounted in it: a pod's volume may be a folder of the user's.
/// Pods have theirs mounted where the agent does not see it, so there should be none.
fn nothing_mounted_in(folder: &Path) -> io::Result<()> {
    // The table has the places as they are, without links.
    let folder = match folder.canonicalize() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        folder => folder?,
    };
    match mounted_in(&fs::read_to_string("/proc/self/mountinfo")?, &folder) {
        Some(place) => Err(io::Error::other(format!(
            "something is still mounted on {place}, so nothing was deleted there"
        ))),
        None => Ok(()),
    }
}

fn mounted_in(table: &str, folder: &Path) -> Option<String> {
    launch::places(table).find(|place| Path::new(place).starts_with(folder))
}

fn remove_tree(folder: &Path) -> io::Result<()> {
    nothing_mounted_in(folder)?;
    match remove_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            Err(io::Error::other(format!("{}: {error}", folder.display())))
        }
        _ => Ok(()),
    }
}

/// Writes an empty file that is there after a loss of power, if it is there at all.
fn mark(file: &Path) -> io::Result<()> {
    if file.exists() {
        return Ok(());
    }
    File::create(file)?.sync_all()?;
    let folder = file.parent().unwrap_or(Path::new("/"));
    File::open(folder)?.sync_all()
}

/// The first start was whole: what it wrote goes to the disk, and then the mark that says so.
fn made_whole(cluster: &Path) -> io::Result<()> {
    let mark_of = cluster.join(WHOLE);
    if mark_of.exists() {
        return Ok(());
    }
    syncfs(File::open(cluster)?)?;
    mark(&mark_of)
}

/// Looks at what is on the disk before k3s does. A first start that broke off left files that
/// k3s does not get over: they go, as long as nobody was given the way to the cluster.
fn look_at(home: &Path) -> io::Result<()> {
    let cluster = home.join("kubernetes");
    if cluster.join(WHOLE).exists() {
        return Ok(());
    }
    if home.join(GIVEN).exists() {
        return Err(io::Error::other(
            "the cluster on the disk is not whole: a file that says it is, is missing. Nothing \
             of it was changed. To begin with a new one, and lose what is in this one: \
             hidecore kubernetes delete",
        ));
    }
    remove_tree(&cluster)?;
    fs::create_dir_all(&cluster)
}

/// All that has to be there before k3s starts.
async fn prepare(tell: &mut impl FnMut(Progress)) -> io::Result<()> {
    agent::engine().await?;
    let controllers = Path::new(environment::CGROUPS).join("docker/cgroup.controllers");
    let controllers = fs::read_to_string(controllers)?;
    if !controllers.split_whitespace().any(|name| name == "cpuset") {
        return Err(io::Error::other(
            "Kubernetes needs the cgroup controller cpuset, and hideCore was not given it",
        ));
    }
    blocking(|| look_at(&here(HOME))).await?;
    let there = here(program(PROGRAM));
    if there.exists() {
        return Ok(());
    }
    step(tell, DOWNLOADING);
    let images = Images::of(&environment::engine()?);
    images
        .pull(IMAGE, |done, total| {
            // Docker hears of the parts one by one, and first of one that is next to nothing.
            let total = if total < DOWNLOADS.0 / 2 { 0 } else { total };
            tell(Progress::Bytes { done, total });
        })
        .await
        .map_err(|error| io::Error::other(format!("k3s could not be had: {error}")))?;
    step(tell, UNPACKING);
    let files = images.open(IMAGE).await?;
    let root = files.root.try_clone()?;
    let copied = blocking(move || {
        let programs = here(HOME).join("kubernetes-program");
        // What broke off, and other versions.
        remove_tree(&programs)?;
        let new = programs.join("new");
        fs::create_dir_all(&programs)?;
        copy::tree(std::os::fd::AsFd::as_fd(&root), &new, &|id| id, &|| false)?;
        syncfs(File::open(&new)?)?;
        fs::rename(&new, programs.join(PROGRAM))?;
        File::open(&programs)?.sync_all()
    })
    .await;
    files.close().await;
    copied?;
    // It is here now.
    if let Err(error) = images.remove(IMAGE).await {
        log!("kubernetes: the image it came in: {error}");
    }
    Ok(())
}

/// Whether there is a cluster on the disk, whole or not: one that was given to nobody and
/// never began is none.
fn is_there() -> bool {
    here(KEPT).join(WHOLE).exists() || here(HOME).join(GIVEN).exists()
}

/// After a start that did not come to be: without a cluster nothing else of it stays either,
/// but for k3s's log, which may say why. The next start begins a new one.
async fn leave_nothing_half() {
    if is_there() {
        return;
    }
    if let Err(error) = remove().await {
        log!("kubernetes: what is left of its start: {error}");
    }
}

/// Takes the cluster from the disk, with all that came for it.
async fn remove() -> io::Result<()> {
    nothing_mounted_in(&here(KEPT))?;
    // Docker keeps those that a container of the user's was made of.
    for image in brought() {
        let options = RemoveImageOptions::default();
        let removed = match docker() {
            Ok(docker) => docker.remove_image(&image, Some(options), None).await,
            Err(error) => return Err(error),
        };
        if let Err(error) = removed {
            log!("kubernetes: the image {image} stays: {error}");
        }
    }
    blocking(|| {
        // The sign last: without it, half a cluster is no cluster.
        remove_tree(&here(KEPT))?;
        remove_tree(&here(HOME).join("kubernetes-program"))?;
        for file in [BROUGHT, GIVEN] {
            remove_file(&here(HOME).join(file))?;
        }
        Ok(())
    })
    .await
}

fn remove_logs() -> io::Result<()> {
    for file in ["kubernetes.log", "kubernetes.log.old"] {
        remove_file(&here(HOME).join(file))?;
    }
    Ok(())
}

/// k3s, and the socket that it has for Docker's.
struct K3s {
    /// Why it ended.
    ended: tokio::sync::oneshot::Receiver<String>,
    _door: tokio::task::JoinSet<()>,
}

impl K3s {
    async fn start(
        engine: hidecore_guest::places::Engine,
        places: Vec<String>,
    ) -> io::Result<Self> {
        let state = environment::docker_socket();
        let door = state.with_file_name(Path::new(DOOR).file_name().expect("it has a name"));
        let door = door::open(
            &door,
            environment::docker_socket(),
            engine,
            places,
            here(HOME).join(BROUGHT),
        )?;
        let (say, ended) = tokio::sync::oneshot::channel();
        blocking(move || {
            let docker = environment::init_of("docker")?;
            clean::make_link()?;
            let mut command = Command::new(init::AGENT);
            command
                .args(["kubernetes", &docker.to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            let Spawned { stderr, exit, .. } = reaper().spawn(&mut command)?;
            let last = Arc::new(Mutex::new(Last::default()));
            if let Some(stderr) = stderr {
                let last = last.clone();
                std::thread::spawn(move || {
                    if let Err(error) = write_down(stderr, &here(HOME), &last) {
                        log!("kubernetes: its log: {error}");
                    }
                });
            }
            std::thread::spawn(move || {
                let exit = exit.recv();
                // Its last words may still be in the pipe.
                std::thread::sleep(Duration::from_millis(200));
                let last = std::mem::take(&mut *last.lock().expect("never poisoned"));
                let how = exit.map_or("it ended".to_owned(), |exit| {
                    format!("k3s ended with {exit}")
                });
                let _ = say.send(match last.fatal.or(last.line) {
                    Some(line) => format!("{how}: {line}"),
                    None => how,
                });
            });
            Ok(())
        })
        .await?;
        Ok(Self { ended, _door: door })
    }
}

/// What k3s said last.
#[derive(Default)]
struct Last {
    fatal: Option<String>,
    line: Option<String>,
}

/// Writes k3s's log, and no more of it than there is room for.
fn write_down(from: ChildStderr, home: &Path, last: &Mutex<Last>) -> io::Result<()> {
    let (file, old) = (home.join("kubernetes.log"), home.join("kubernetes.log.old"));
    let turn = || -> io::Result<File> {
        if file.exists() {
            fs::rename(&file, &old)?;
        }
        File::create(&file)
    };
    // One that cannot be written, on a full disk, is no reason to let k3s wait at its pipe.
    let mut log = turn();
    let mut written = 0;
    let mut lines = BufReader::new(from);
    let mut line = Vec::new();
    loop {
        line.clear();
        if lines.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        if written > LONGEST_LOG {
            (log, written) = (turn(), 0);
        }
        written += line.len() as u64;
        if let Ok(log) = &mut log {
            let _ = log.write_all(&line);
        }
        let text = String::from_utf8_lossy(&line);
        let mut last = last.lock().expect("never poisoned");
        match fatal(&text) {
            // It says the same again with where it was, and what comes after it is what it led to.
            Some(said) => {
                last.fatal.get_or_insert(said);
            }
            None if !text.trim().is_empty() => last.line = Some(text.trim().to_owned()),
            None => {}
        }
    }
}

/// What a line of k3s's log says, if it is why k3s ends: by itself, or because a part of it
/// did. The Kubernetes in it has its own way to write that.
fn fatal(line: &str) -> Option<String> {
    const A_PART: &str = "Shutdown request received: ";
    let panic = line.strip_prefix("panic: ");
    let entry = panic.unwrap_or(line);
    let is_kubernetes = entry
        .strip_prefix('F')
        .and_then(|entry| entry.split_once(' '))
        .is_some_and(|(day, _)| day.len() == 4 && day.bytes().all(|byte| byte.is_ascii_digit()));
    if is_kubernetes {
        return entry.split_once("] ").map(|(_, said)| said.trim().into());
    }
    if let Some(said) = panic {
        return Some(said.trim().into());
    }
    // Quoted where it has spaces, as Go does.
    let plain = |said: &str| serde_json::from_str(said).unwrap_or_else(|_| said.to_owned());
    if let Some((_, said)) = line.split_once("level=fatal msg=") {
        return Some(plain(said.trim()));
    }
    let (_, said) = line.split_once("level=error msg=")?;
    plain(said.trim()).strip_prefix(A_PART).map(plain)
}

/// Waits until the cluster takes work: its API answers, its node is there, and what every pod
/// needs is in the namespace that everybody begins in.
async fn ready() -> io::Result<()> {
    let began = Instant::now();
    let asked: [&'static [&'static str]; 3] = [
        &["get", "--raw", "/readyz"],
        &[
            "wait",
            "--for=condition=Ready",
            "--timeout=30s",
            "node/hidecore",
        ],
        &["get", "serviceaccount", "default", "--namespace=default"],
    ];
    for question in asked {
        loop {
            let said = blocking(move || kubectl(question)).await;
            let Err(error) = said else { break };
            if began.elapsed() > PATIENCE {
                return Err(io::Error::other(format!(
                    "k3s did not get ready in {} minutes: {error}",
                    PATIENCE.as_secs() / 60
                )));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
    // A cluster that was kept has its pods as they were when it stopped, until kubelet looked at
    // each. Services lead to the addresses of then, which others may have by now.
    let began = Instant::now();
    while !pods_are_of_now().await? {
        if began.elapsed() > KUBELETS_TURN {
            log!("kubernetes: some of its pods are still as they were when it stopped");
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Ok(())
}

/// Whether every container that the cluster says is ready runs.
async fn pods_are_of_now() -> io::Result<bool> {
    const READY: [&str; 4] = [
        "get",
        "pods",
        "-A",
        "-o=jsonpath={.items[*].status.containerStatuses[?(@.ready==true)].containerID}",
    ];
    let ready = blocking(|| kubectl(&READY)).await?;
    let running = docker()?
        .list_containers(None::<ListContainersOptions>)
        .await
        .map_err(io::Error::other)?;
    let running: HashSet<_> = running.into_iter().filter_map(|one| one.id).collect();
    Ok(all_run(&ready, &running))
}

/// `ready` is as the cluster writes them: `docker://` and the ID.
fn all_run(ready: &str, running: &HashSet<String>) -> bool {
    let ids = ready.split_whitespace();
    let mut ids = ids.map(|one| one.strip_prefix("docker://").unwrap_or(one));
    ids.all(|id| running.contains(id))
}

fn kubectl(args: &[&str]) -> io::Result<String> {
    let config = here(KEPT).join("rancher/kubeconfig");
    if !config.exists() {
        return Err(io::Error::other("it has written no kubeconfig"));
    }
    let (exit, said, wrong) = reaper().output(
        Command::new(here(program(PROGRAM)).join("bin/kubectl"))
            .arg("--kubeconfig")
            .arg(config)
            .arg("--request-timeout=30s")
            .args(args)
            .env_clear()
            .env("HOME", "/root"),
    )?;
    match exit.code {
        Some(0) => Ok(said),
        _ => Err(io::Error::other(
            wrong.trim().lines().last().unwrap_or_default().to_owned(),
        )),
    }
}

/// Ends k3s, as it likes to be ended for a while and then without asking. Its containers go
/// on.
fn end_k3s() {
    let mut cgroups = cgroups().to_vec();
    cgroups.retain(|cgroup| cgroup.exists());
    let runs = || {
        cgroups.iter().any(|cgroup| {
            fs::read_to_string(cgroup.join("cgroup.events"))
                .is_ok_and(|events| events.lines().any(|line| line == "populated 1"))
        })
    };
    // All at once: ours, which waits for k3s, has nothing to add.
    for cgroup in &cgroups {
        let procs = fs::read_to_string(cgroup.join("cgroup.procs")).unwrap_or_default();
        for pid in procs.split_whitespace().filter_map(|pid| pid.parse().ok()) {
            signal(pid, Signal::TERM);
        }
    }
    let began = Instant::now();
    while runs() && began.elapsed() < GRACE {
        std::thread::sleep(Duration::from_millis(50));
    }
    for cgroup in &cgroups {
        if let Err(error) =
            environment::kill_cgroup(cgroup).and_then(|()| environment::remove_cgroup(cgroup))
        {
            log!("kubernetes: ending k3s: {error}");
        }
    }
}

/// Takes away what is left of a cluster once k3s ended: its containers, what it mounted, its
/// part of the network and its cgroups.
async fn clear() {
    if let Err(error) = remove_containers().await {
        log!("kubernetes: its containers: {error}");
    }
    let _ = tokio::task::spawn_blocking(|| {
        clean::network(&here(program(PROGRAM)).join("bin/ipset"));
        let mounts = environment::init_of("docker").and_then(|docker| {
            let mut command = Command::new(init::AGENT);
            command.args(["kubernetes-clear", &docker.to_string()]);
            let (exit, _, said) = reaper().output(&mut command)?;
            match exit.code {
                Some(0) => Ok(()),
                _ => Err(io::Error::other(said.trim().to_owned())),
            }
        });
        if let Err(error) = mounts {
            log!("kubernetes: its mounts: {error}");
        }
        // All of these were of containers that are gone.
        for (what, done) in [
            ("addresses", remove_tree(&here(KEPT).join("cni"))),
            ("logs", remove_tree(&here(KEPT).join("log"))),
            ("cgroups", remove_kubepods()),
        ] {
            if let Err(error) = done {
                log!("kubernetes: its {what}: {error}");
            }
        }
    })
    .await;
}

/// Where kubelet has the pods.
fn kubepods() -> PathBuf {
    Path::new(environment::CGROUPS).join("docker/kubepods")
}

fn remove_kubepods() -> io::Result<()> {
    let pods = kubepods();
    environment::kill_cgroup(&pods)?;
    environment::remove_cgroup(&pods)
}

fn docker() -> io::Result<Docker> {
    let socket = environment::docker_socket();
    Docker::connect_with_unix(&socket.to_string_lossy(), 60, bollard::API_DEFAULT_VERSION)
        .map_err(io::Error::other)
}

/// The images that Kubernetes brought for itself, and that are the cluster's to take away.
fn brought() -> Vec<String> {
    let noted = fs::read_to_string(here(HOME).join(BROUGHT)).unwrap_or_default();
    noted.lines().map(str::to_owned).collect()
}

/// What a folder takes on the disk, without what is mounted in it. What goes while this looks
/// takes nothing.
fn used_by(folder: &Path) -> u64 {
    let Ok(about) = fs::symlink_metadata(folder) else {
        return 0;
    };
    let mut used = about.blocks() * 512;
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let Ok(this) = entry.metadata() else { continue };
            if this.dev() != about.dev() {
                continue;
            }
            used += this.blocks() * 512;
            if this.is_dir() {
                folders.push(entry.path());
            }
        }
    }
    used
}

async fn remove_containers() -> io::Result<()> {
    let docker = docker()?;
    let filters = HashMap::from([("label".to_owned(), vec![POD_LABEL.to_owned()])]);
    let options = ListContainersOptions {
        all: true,
        filters: Some(filters),
        ..ListContainersOptions::default()
    };
    let containers = docker.list_containers(Some(options)).await;
    let mut removing = tokio::task::JoinSet::new();
    for container in containers.map_err(io::Error::other)? {
        let Some(id) = container.id else { continue };
        let docker = docker.clone();
        removing.spawn(async move {
            let options = RemoveContainerOptions {
                force: true,
                v: true,
                ..RemoveContainerOptions::default()
            };
            docker.remove_container(&id, Some(options)).await
        });
    }
    let mut failed = None;
    while let Some(removed) = removing.join_next().await {
        if let Ok(Err(error)) = removed {
            failed = Some(io::Error::other(error));
        }
    }
    failed.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_services_are_connected_to() {
        for address in ["127.0.0.1", "10.42.0.7", "10.44.0.1", "192.168.0.1"] {
            let refused = connect(address.parse().unwrap(), 80).await.unwrap_err();
            assert!(refused.to_string().contains("no service"), "{refused}");
        }
        let off = connect(Ipv4Addr::new(10, 43, 0, 9), 80).await.unwrap_err();
        assert_eq!(off.to_string(), "Kubernetes is off");
    }

    #[test]
    fn a_pod_of_the_last_time_is_not_ready() {
        let running = HashSet::from(["aa".to_owned(), "bb".to_owned()]);
        assert!(all_run("", &running));
        assert!(all_run("docker://bb docker://aa", &running));
        assert!(!all_run("docker://aa docker://cc", &running));
    }

    #[test]
    fn what_is_mounted_in_a_folder_keeps_it() {
        let table = "\
100 1 0:1 / / rw - overlay overlay rw
101 100 8:1 / /data rw - ext4 /dev/vdb rw
102 101 0:9 / /data/kubernetes2 rw - tmpfs tmpfs rw
103 101 0:9 / /data/a\\040b/kubelet/pods/1 rw shared:2 - virtiofs home rw
";
        let found = |folder| mounted_in(table, Path::new(folder));
        assert_eq!(found("/data/kubernetes"), None);
        assert_eq!(found("/data/kubernetes2").unwrap(), "/data/kubernetes2");
        assert_eq!(found("/data/a b").unwrap(), "/data/a b/kubelet/pods/1");

        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("x"), "x").unwrap();
        remove_tree(folder.path()).unwrap();
        assert!(!folder.path().exists());
        remove_tree(folder.path()).unwrap();
        // One of the kernel's own, in every system that has the table.
        let why = nothing_mounted_in(Path::new("/proc")).unwrap_err();
        assert!(why.to_string().contains("/proc"), "{why}");
    }

    #[test]
    fn a_cluster_is_emptied_only_while_it_is_nobody_s() {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path();
        let cluster = home.join("kubernetes");
        let file = cluster.join("rancher/something");
        look_at(home).unwrap();
        assert!(cluster.is_dir());
        let write = || {
            fs::create_dir_all(cluster.join("rancher")).unwrap();
            fs::write(&file, "x").unwrap();
        };
        // The first start broke off.
        write();
        look_at(home).unwrap();
        assert!(!file.exists());
        // It was whole.
        write();
        made_whole(&cluster).unwrap();
        look_at(home).unwrap();
        assert!(file.exists());
        // And then somebody had it, and the mark went.
        mark(&home.join(GIVEN)).unwrap();
        fs::remove_file(cluster.join(WHOLE)).unwrap();
        let why = look_at(home).unwrap_err().to_string();
        assert!(why.contains("hidecore kubernetes delete"), "{why}");
        assert!(
            file.exists(),
            "nothing is deleted on the word of one missing file"
        );
        // Also with nothing of it left.
        fs::remove_dir_all(&cluster).unwrap();
        look_at(home).unwrap_err();
    }

    #[test]
    fn what_k3s_says_last() {
        let line = r#"time="2026-12-24T10:00:00Z" level=fatal msg="failed to find \"cpuset\"""#;
        assert_eq!(fatal(line).unwrap(), "failed to find \"cpuset\"");
        assert_eq!(fatal("level=fatal msg=oops\n").unwrap(), "oops");
        assert_eq!(fatal("level=info msg=\"fatal\""), None);
        // As the Kubernetes in it says it, twice, and then where it was.
        let hook =
            r#"F1224 18:54:17.965433    6018 hooks.go:203] PostStartHook "some" failed: not yet"#;
        let said = "PostStartHook \"some\" failed: not yet";
        assert_eq!(fatal(hook).unwrap(), said);
        assert_eq!(fatal(&format!("panic: {hook}\n")).unwrap(), said);
        assert_eq!(
            fatal("panic: runtime error: oops").unwrap(),
            "runtime error: oops"
        );
        for other in [
            "goroutine 4794 [running]:",
            "Failed [to] do it",
            "E1224 18:53:47.1 6018 options.go:205] The manifest file is empty",
            "\t/go/pkg/hooks.go:167 +0x10e",
        ] {
            assert_eq!(fatal(other), None, "{other}");
        }
        let part =
            r#"level=error msg="Shutdown request received: \"kubelet exited: no \\\"x\\\"\"""#;
        assert_eq!(fatal(part).unwrap(), "kubelet exited: no \"x\"");
        assert_eq!(fatal(r#"level=error msg="not ready""#), None);
    }
}
