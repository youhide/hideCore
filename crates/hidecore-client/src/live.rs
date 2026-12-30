//! What runs now, kept up to date (ADR 0018).
//!
//! [`Live`] follows the engine's state on the daemon's control socket, and
//! while the VM runs, Docker's events on the daemon's socket for watching.
//! That socket never starts the VM, never resumes it and does not count as
//! use, so an open window costs nothing: the VM idles as if nobody looked.
//! Only what the user asks for ([`Action`]) goes through the Docker socket,
//! which wakes the VM. The one exception: a frozen VM of which nothing is
//! known yet is resumed once, to read what is in it.
//!
//! Everything arrives as whole [`Snapshot`]s. `changed` is called, on one of
//! this module's threads, whenever there is a new one or a [`Logs`] grew.
//!
//! The engine may be one on another computer ([`Live::far`]). Then its connection stands for
//! the daemon: what is known stays when that is lost, since containers go on over there.

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use hidecore_core::computer::{self, Computer, NewComputer, Order};
use hidecore_core::config::Config;
use hidecore_core::desktop::NoWindows;
use hidecore_core::disk::{Compacted, DiskUse};
use hidecore_core::kubernetes::{Contents, Kubernetes, Room};
use hidecore_core::machine::{Choices, Machine, NewMachine, Progress as MachineProgress};
use hidecore_core::model::{EngineState, Fell, Https, LostPort};
use hidecore_core::paths::Paths;
use hidecore_core::protocol::{ClientMessage, ServerMessage};
use hidecore_core::room::RoomLeft;
use hidecore_core::usb::Usb;
use hidecore_core::volumes::KeptVolume;
use serde_json::{Value, json};

use crate::activity::{self, Looker, Looking, Sample, Stop};
pub use crate::answer::MOST_ITEMS;
use crate::answer::{self, COUNT, shown};
use crate::builds::{self, Build, BuildState, History, Progress};
use crate::compact;
use crate::computers;
use crate::config;
use crate::control::Client;
use crate::docker::{Engine, Frames, Payload, Stopper, text};
pub use crate::falls::Fall;
use crate::falls::{self, Falls};
use crate::files::{self, Copied, Entry, Files, Name, Place, Shown};
use crate::kubernetes;
use crate::logs::{Lines, LogLine};
use crate::machines;
use crate::model::{
    Condition, Container, ContainerState, Details, Image, InPod, Network, Project, Usage, Volume,
    array, leave_projects,
};
use crate::remote::{Address, Answer, State as Connection};
use crate::remote::{Ending, Place as Folder, Remote};
use crate::shell;
use crate::time::Time;
use crate::unused::{self, Unused, What};
use crate::usb;
use crate::volume_snapshots;

/// How long to wait before connecting again, at first and at most.
const RETRY: (Duration, Duration) = (Duration::from_millis(200), Duration::from_secs(3));

/// Events come in bursts (a Compose project starting): they are gathered
/// until this much quiet, but never for longer than the second.
const GATHER: (Duration, Duration) = (Duration::from_millis(40), Duration::from_millis(400));

/// Docker tells of a pause before its own list has it, and writes to the disk in between.
/// So the containers are read once more when no event came for this long.
const SETTLE: Duration = Duration::from_secs(1);

/// The lines of a container kept, and asked for at first.
const MOST_LINES: usize = 10_000;
/// Those asked for at first from another computer, which may be far: ten times that is most
/// of a second there.
const FAR_LINES: usize = 1_000;

/// Between two words about a copy.
const TELL: Duration = Duration::from_millis(100);

/// Keeps the connection to another computer for as long as something goes on there, also after
/// nobody looks at that computer any more.
#[derive(Clone, Default)]
pub struct Held(#[allow(dead_code)] Option<Arc<dyn Any + Send + Sync>>);

impl fmt::Debug for Held {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(if self.0.is_some() { "Held" } else { "Nothing" })
    }
}

/// The Docker of another computer, once it was asked how it wants to be spoken to. Each question
/// would else begin with that one, which is another way there and back. Nothing for this
/// computer, whose Docker may be another one after a while.
#[derive(Clone, Debug, Default)]
pub struct Known(Option<Arc<Mutex<Option<Engine>>>>);

impl Known {
    fn new() -> Self {
        Self(Some(Arc::default()))
    }

    fn get(&self, socket: &Path) -> io::Result<Engine> {
        let Some(known) = &self.0 else {
            return Engine::connect(socket);
        };
        let of = || known.lock().expect("never poisoned");
        if let Some(engine) = of().clone() {
            return Ok(engine);
        }
        let engine = Engine::connect(socket)?;
        *of() = Some(engine.clone());
        Ok(engine)
    }

    fn forget(&self) {
        if let Some(known) = &self.0 {
            *known.lock().expect("never poisoned") = None;
        }
    }
}

/// The daemon's sockets.
#[derive(Clone, Debug)]
pub struct Sockets {
    pub control: PathBuf,
    /// The Docker API, for looking: nothing here counts as use.
    pub watch: PathBuf,
    /// The Docker API, for doing: a connection wakes the VM.
    pub docker: PathBuf,
    pub held: Held,
    pub known: Known,
}

impl Sockets {
    /// Docker, to do something. This wakes the VM.
    pub fn engine(&self) -> io::Result<Engine> {
        self.known.get(&self.docker)
    }

    /// What the files of this computer's volumes take on the disk. `None` on another one, where
    /// only Docker can be asked, and with an older daemon.
    fn measured(&self) -> Option<BTreeMap<String, u64>> {
        let mut client = connect(&self.control).ok()?;
        let sizes = volume_snapshots::sizes(&mut client).ok()?;
        let sizes = sizes.into_iter();
        Some(sizes.map(|(name, size)| (shown(&name), size)).collect())
    }

    /// Docker, to look.
    fn watched(&self) -> io::Result<Engine> {
        self.known.get(&self.watch)
    }

    pub fn of(paths: &Paths) -> Self {
        Self {
            control: paths.control_socket.clone(),
            watch: paths.docker_watch_socket.clone(),
            docker: paths.docker_socket.clone(),
            held: Held::default(),
            known: Known::default(),
        }
    }
}

/// An engine on another computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Far {
    /// What the user calls it: its Docker context.
    pub name: String,
    pub connection: Connection,
    /// When it was last connected, in seconds since 1970, if it is not now.
    pub seen: Option<i64>,
}

/// Everything known at one moment.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// The other computer that all of this is of. `None` for this one.
    pub far: Option<Far>,
    /// `None` while no daemon answers, or while the other computer does not.
    pub engine: Option<EngineState>,
    /// Why the daemon or Docker could not be followed, until they can, or what a start waits for.
    pub problem: Option<String>,
    /// Whether the lists were ever read: before that they are empty because
    /// nobody looked.
    pub loaded: bool,
    /// Sorted by name, all four. They stay as last seen while the VM is
    /// stopped.
    pub containers: Arc<Vec<Container>>,
    pub images: Arc<Vec<Image>>,
    pub volumes: Arc<Vec<Volume>>,
    pub networks: Arc<Vec<Network>>,
    /// Of which of them the lists have only the first.
    pub all: All,
    /// Bytes, by volume, as of the last [`Live::read_volume_sizes`].
    pub volume_sizes: Arc<BTreeMap<String, u64>>,
    /// The names of volumes that have snapshots here, also of those that are gone. They are read
    /// while the engine runs, and with every news about volumes: nothing is started for it.
    pub kept_volumes: Arc<Vec<KeptVolume>>,
    /// The newest first. Those of the engine's own BuildKit, which `docker
    /// build` uses.
    pub builds: Arc<Vec<Build>>,
    /// The engine does not tell of its builds, as Podman.
    pub no_builds: bool,
    /// The Linux machines, by name. The daemon knows them also while the VM is
    /// stopped.
    pub machines: Arc<Vec<Machine>>,
    /// Why some of them may be missing.
    pub machines_trouble: Option<String>,
    /// The whole computers, by name: machines that have a screen (ADR 0042).
    pub computers: Arc<Vec<Computer>>,
    /// The port of the names under `hidecore.localhost`, when there are any.
    pub domains: Option<u16>,
    /// The same over HTTPS, if the user set it up.
    pub https: Option<Https>,
    /// The ports of containers that nothing answers on here.
    pub lost_ports: Vec<LostPort>,
    /// Why Linux programs cannot open windows here, if they cannot.
    pub no_windows: Option<NoWindows>,
    /// Why the engine does not run though nobody stopped it.
    pub fell: Option<Fell>,
    /// The containers that ended by themselves, the newest last: [`falls::MOST`] of them.
    pub falls: Arc<Vec<Fall>>,
    /// What is left on this computer's disk.
    pub room: RoomLeft,
    /// The text of `config.toml` that the daemon started with.
    pub config: Option<String>,
    /// The engine is away because its disk gives space back, whoever asked for that.
    pub compacting: bool,
    /// Whether Kubernetes is on, and how it goes.
    pub kubernetes: Kubernetes,
    /// What is plugged into this computer, for Linux.
    pub usb: Usb,
    /// What this computer does not let the engine have, as [`Status`] has it.
    pub lacking: Arc<Vec<String>>,
    /// What runs in the cluster, while [`Live::watch_cluster`] says that somebody looks.
    pub cluster: Arc<Contents>,
}

/// How many of each kind there are, where that is more than its list has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct All {
    pub containers: Option<usize>,
    pub images: Option<usize>,
    pub volumes: Option<usize>,
    pub networks: Option<usize>,
}

impl Snapshot {
    /// Frozen before anybody here read what is in it.
    fn is_unread(&self) -> bool {
        self.engine == Some(EngineState::Frozen) && !self.loaded
    }

    pub fn container(&self, id: &str) -> Option<&Container> {
        self.containers.iter().find(|container| container.id == id)
    }

    /// The pod of this computer's cluster that a container is of. That of another computer
    /// has no pages: its containers are shown as any.
    pub fn pod_of<'a>(&self, container: &'a Container) -> Option<InPod<'a>> {
        container.pod().filter(|_| self.far.is_none())
    }

    /// The containers that are the user's: those of pods are Kubernetes'.
    pub fn own(&self) -> impl Iterator<Item = &Container> {
        let all = self.containers.iter();
        all.filter(|one| self.pod_of(one).is_none())
    }
}

/// Something the user asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    StartEngine,
    StopEngine,
    /// Opens a shell in the user's terminal.
    OpenShell(shell::Place),
    StartContainer(String),
    StopContainer(String),
    RestartContainer(String),
    UnpauseContainer(String),
    /// Stops it first when it runs. Its volumes stay.
    RemoveContainer(String),
    /// The Compose project of this name: its services, in the order they need
    /// each other.
    StartProject(String),
    StopProject(String),
    RestartProject(String),
    /// As `docker compose down`: its containers and networks. Its volumes
    /// stay.
    RemoveProject(String),
    /// By all its tags, or by its ID when it has none.
    RemoveImage(Vec<String>),
    RemoveVolume(String),
    /// The same, and then these of its snapshots. They stay if Docker keeps the volume.
    RemoveVolumeAndSnapshots(String, Vec<String>),
    /// Deletes these snapshots of a volume, which may be gone itself.
    ForgetVolumeSnapshots(String, Vec<String>),
    RemoveNetwork(String),
    /// From the history only: its image and its cache stay.
    RemoveBuild(String),
    /// The Linux machine of this name.
    StartMachine(String),
    StopMachine(String),
    RestartMachine(String),
    /// Stops it first when it runs.
    DeleteMachine(String),
    SetMachine(String, Choices),
    /// Whether its programs may run commands here.
    AllowCommands(String, bool),
    /// Deletes a snapshot of a machine.
    ForgetSnapshot(String, String),
    /// Has a whole computer do something. To be shown, it is started.
    OrderComputer(String, Order),
    SetComputer(String, computer::Choices),
    DeleteComputer(String),
    /// Turns Kubernetes off. The cluster is kept.
    TurnOffKubernetes,
    /// The same, and deletes the cluster.
    DeleteKubernetes,
    /// Whether this computer's serial ports can go to Linux at all.
    WantUsb(bool),
    /// Gives the one with this ID to Linux, or takes it back.
    GiveDevice(String, bool),
    /// Deletes this very pod, and none that has its name by now.
    DeletePod {
        namespace: String,
        name: String,
        id: String,
    },
}

impl Action {
    /// Whether it is Docker that is asked, which another computer has too. The rest is
    /// hideCore's own, and only here.
    fn is_dockers(&self) -> bool {
        match self {
            Self::OpenShell(place) => matches!(place, shell::Place::Container(_)),
            Self::StartContainer(_)
            | Self::StopContainer(_)
            | Self::RestartContainer(_)
            | Self::UnpauseContainer(_)
            | Self::RemoveContainer(_)
            | Self::StartProject(_)
            | Self::StopProject(_)
            | Self::RestartProject(_)
            | Self::RemoveProject(_)
            | Self::RemoveImage(_)
            | Self::RemoveVolume(_)
            | Self::RemoveNetwork(_)
            | Self::RemoveBuild(_) => true,
            Self::StartEngine
            | Self::StopEngine
            | Self::StartMachine(_)
            | Self::StopMachine(_)
            | Self::RestartMachine(_)
            | Self::DeleteMachine(_)
            | Self::SetMachine(..)
            | Self::AllowCommands(..)
            | Self::ForgetSnapshot(..)
            | Self::RemoveVolumeAndSnapshots(..)
            | Self::ForgetVolumeSnapshots(..)
            | Self::OrderComputer(..)
            | Self::SetComputer(..)
            | Self::DeleteComputer(_)
            | Self::TurnOffKubernetes
            | Self::DeleteKubernetes
            | Self::WantUsb(_)
            | Self::GiveDevice(..)
            | Self::DeletePod { .. } => false,
        }
    }
}

pub struct Live {
    shared: Arc<Shared>,
    /// The connection to another computer, and what it was made to.
    remote: Option<(Arc<Remote>, Address)>,
}

struct Shared {
    sockets: Sockets,
    changed: Box<dyn Fn() + Send + Sync>,
    state: Mutex<State>,
    /// Told on every change of `state`.
    news: Condvar,
}

#[derive(Default)]
struct State {
    snapshot: Snapshot,
    closed: bool,
    /// What the threads wait on, to end it.
    control: Option<Stopper>,
    events: Option<Stopper>,
    builds: Option<Stopper>,
    cluster: Option<Stopper>,
    /// Whether somebody looks at what runs in the cluster.
    watches_cluster: bool,
    kept: Option<Stopper>,
    /// Whether [`Snapshot::kept_volumes`] is to be read again.
    kept_are_old: bool,
}

impl Live {
    pub fn start(sockets: Sockets, changed: impl Fn() + Send + Sync + 'static) -> Self {
        let shared = Shared::new(sockets, Snapshot::default(), changed);
        shared.follow("daemon", Shared::follow_daemon);
        shared.follow("docker", Shared::follow_docker);
        shared.follow("builds", Shared::follow_builds);
        shared.follow("cluster", Shared::follow_cluster);
        shared.state().kept_are_old = true;
        shared.follow("kept", Shared::follow_kept);
        Self {
            shared,
            remote: None,
        }
    }

    /// The same for the engine at `address`, which the user calls `name`. The files of the
    /// connection are in the folder `within`.
    pub fn far(
        name: &str,
        address: Address,
        within: &Path,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::far_at(name, address, Remote::place(within)?, changed)
    }

    pub(crate) fn far_at(
        name: &str,
        address: Address,
        place: Folder,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let sockets = Sockets {
            // Nobody listens there.
            control: place.nobody(),
            watch: place.docker(),
            docker: place.docker(),
            held: Held::default(),
            known: Known::new(),
        };
        let snapshot = Snapshot {
            far: Some(Far {
                name: name.to_owned(),
                connection: Connection::Connecting,
                seen: None,
            }),
            ..Snapshot::default()
        };
        let shared = Shared::new(sockets, snapshot, changed);
        let tells = Arc::downgrade(&shared);
        let remote = Remote::at(address.clone(), place, move |connection| {
            if let Some(shared) = tells.upgrade() {
                shared.set_connection(connection);
            }
        })?;
        shared.follow("docker", Shared::follow_docker);
        shared.follow("builds", Shared::follow_builds);
        Ok(Self {
            shared,
            remote: Some((Arc::new(remote), address)),
        })
    }

    /// Somebody looks: the connection to another computer has to be there, or is tried now.
    pub fn look(&self) {
        if let Some((remote, _)) = &self.remote {
            remote.look();
        }
    }

    /// Ends a connection to another computer because the program ends.
    pub fn end(&self) -> Option<Ending> {
        self.remote.as_ref().map(|(remote, _)| remote.end())
    }

    /// The user did something about a connection that waits for them.
    pub fn try_again(&self) {
        if let Some((remote, _)) = &self.remote {
            remote.again();
        }
    }

    /// What the user says to a question of the connection's. With `None` they give it up.
    pub fn answer(&self, id: u64, answer: Option<Answer>) {
        if let Some((remote, _)) = &self.remote {
            match answer {
                Some(answer) => remote.answer(id, answer),
                None => remote.close(id),
            }
        }
    }

    /// Whether the engine is there to be asked. That of this computer is woken instead.
    fn is_there(&self) -> io::Result<()> {
        match &self.shared.state().snapshot.far {
            Some(far) if far.connection != Connection::Connected => Err(not_connected(&far.name)),
            _ => Ok(()),
        }
    }

    /// The name of the other computer that this is of.
    fn computer(&self) -> Option<String> {
        let state = self.shared.state();
        state.snapshot.far.as_ref().map(|far| far.name.clone())
    }

    /// `action` as it is to be done here. On another computer that is only what its Docker
    /// does, and a shell gets there by the address that this connection was made to.
    fn allowed(&self, action: Action) -> io::Result<Action> {
        // What `ssh` asks in a terminal is how the user lets hideCore in.
        let is_ssh = matches!(action, Action::OpenShell(shell::Place::Server(_)));
        let Some(computer) = self.computer().filter(|_| !is_ssh) else {
            return Ok(action);
        };
        if !action.is_dockers() {
            return Err(io::Error::other(format!(
                "that is hideCore's own, and {computer} has only its Docker here"
            )));
        }
        self.is_there()?;
        match action {
            Action::OpenShell(shell::Place::Container(name)) => {
                self.shell_there(computer, name).map(Action::OpenShell)
            }
            action => Ok(action),
        }
    }

    fn shell_there(&self, computer: String, name: String) -> io::Result<shell::Place> {
        let (remote, address) = self.remote.as_ref().ok_or(io::ErrorKind::NotConnected)?;
        let there = remote.there();
        if !there.has_command {
            return Err(io::Error::other(format!(
                "a shell there needs a docker command, and SSH finds none on {computer}"
            )));
        }
        let state = self.shared.state();
        let mut containers = state.snapshot.containers.iter();
        let container = containers.find(|one| one.name == name);
        let container = container.ok_or_else(|| io::Error::other("the container is gone"))?;
        Ok(shell::Place::There(shell::There {
            address: address.clone(),
            computer,
            socket: there.socket,
            id: container.id.clone(),
            name,
            shell: "sh",
        }))
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared.state().snapshot.clone()
    }

    /// Does `action` on a thread of its own, then calls `done` there. It goes on if this is
    /// dropped meanwhile.
    pub fn act(&self, action: Action, done: impl FnOnce(io::Result<()>) + Send + 'static) {
        let (action, sockets, far) = (self.allowed(action), self.sockets(), self.computer());
        let shared = self.shared.clone();
        spawn("action", move || {
            let result = action.and_then(|action| {
                let done = act(&sockets, action.clone());
                if let Action::ForgetVolumeSnapshots(..) | Action::RemoveVolumeAndSnapshots(..) =
                    action
                {
                    // Also after an error: some may be gone.
                    shared.read_kept();
                }
                done?;
                // Docker's event about it comes later: nothing is to show what is gone.
                shared.update(|snapshot| forget(snapshot, &action));
                Ok(())
            });
            done(result.map_err(|error| lost(far.as_deref(), error)));
        });
    }

    /// Asks Docker for what no [`Action`] stands for, on a thread of its own, then
    /// calls `done` there. This is use: it wakes the VM.
    pub fn docker<T>(
        &self,
        ask: impl FnOnce(&Engine) -> io::Result<T> + Send + 'static,
        done: impl FnOnce(io::Result<T>) + Send + 'static,
    ) {
        let (is_there, sockets, far) = (self.is_there(), self.sockets(), self.computer());
        spawn("ask", move || {
            // All of it, and not only the path: it holds the connection.
            let sockets = sockets;
            let engine = is_there.and_then(|()| sockets.engine());
            let result = engine.and_then(|engine| ask(&engine));
            done(result.map_err(|error| lost(far.as_deref(), error)));
        });
    }

    /// What nothing uses now, by name. This is use: it wakes the VM.
    pub fn unused(&self, what: What, done: impl FnOnce(io::Result<Vec<Unused>>) + Send + 'static) {
        let sockets = self.sockets();
        let find = move |engine: &Engine| {
            let mut all = unused::find(engine, what)?;
            if what == What::Volumes
                && let Some(sizes) = sockets.measured()
            {
                for one in &mut all {
                    one.size = sizes.get(&one.id).copied();
                }
            }
            Ok(all)
        };
        self.docker(find, done);
    }

    /// The daemon's sockets, for [work](crate::work) that goes on by itself. The connection to
    /// another computer stays for as long as they do.
    pub fn sockets(&self) -> Sockets {
        let sockets = self.shared.sockets.clone();
        if let Some((remote, _)) = &self.remote {
            let held = Held(Some(remote.clone()));
            return Sockets { held, ..sockets };
        }
        sockets
    }

    /// Looks closer at a container, on a thread of its own.
    pub fn details(&self, id: &str, done: impl FnOnce(io::Result<Details>) + Send + 'static) {
        let (shared, id) = (self.shared.clone(), id.to_owned());
        spawn("details", move || {
            shared.resume();
            done((shared.sockets.watched()).and_then(|engine| details(&engine, &id)));
        });
    }

    /// Follows the output of containers, each by its ID and what to call it,
    /// until the [`Logs`] is dropped, through their restarts and the VM's.
    pub fn logs(&self, containers: &[(String, String)]) -> Logs {
        let logs = Arc::new(LogsShared::default());
        let is_far = self.shared.is(|snapshot| snapshot.far.is_some());
        let most = if is_far { FAR_LINES } else { MOST_LINES };
        let tail = most / containers.len().max(1);
        for (id, name) in containers {
            let (shared, weak) = (self.shared.clone(), Arc::downgrade(&logs));
            let source = LogSource {
                id: id.clone(),
                name: name.as_str().into(),
                tail: tail.to_string(),
            };
            spawn("logs", move || {
                shared.resume();
                shared.follow_logs(&source, &weak);
            });
        }
        Logs { shared: logs }
    }

    /// Follows the steps of a build until the [`Building`] is dropped; those
    /// of one that ended come all at once.
    pub fn build(&self, id: &str) -> Building {
        let building = Arc::new(BuildingShared::default());
        let (shared, followed) = (self.shared.clone(), building.clone());
        let id = id.to_owned();
        spawn("build", move || {
            shared.resume();
            shared.follow_build(&id, &followed);
        });
        Building { shared: building }
    }

    /// Reads what is in a folder of a [`Place`], on a thread of its
    /// own. It has a paused VM go on, but does not start one: while that
    /// sleeps, it is an error.
    pub fn folder(
        &self,
        place: &Place,
        path: &[Name],
        done: impl FnOnce(io::Result<Vec<Entry>>) + Send + 'static,
    ) {
        let shared = self.shared.clone();
        let (place, path) = (place.clone(), path.to_vec());
        spawn("folder", move || {
            shared.resume();
            let files = Files::open(&shared.sockets.control, &place, false);
            done(files.and_then(|mut files| files.list(&path)));
        });
    }

    /// Reads a file to show it, as [`Self::folder`] does.
    pub fn file(
        &self,
        place: &Place,
        path: &[Name],
        done: impl FnOnce(io::Result<Shown>) + Send + 'static,
    ) {
        let shared = self.shared.clone();
        let (place, path) = (place.clone(), path.to_vec());
        spawn("file", move || {
            shared.resume();
            done(files::show(&shared.sockets.control, &place, &path));
        });
    }

    /// Saves a copy of a file or a folder as `to`, and tells how it goes now
    /// and then, until it ends or the [`Copying`] is dropped: then nothing of
    /// it stays. This is use: it wakes the VM and keeps it up.
    pub fn copy(
        &self,
        place: &Place,
        path: &[Name],
        to: PathBuf,
        mut on: impl FnMut(Copy) + Send + 'static,
    ) -> Copying {
        let following = Arc::new(Mutex::new(Following::default()));
        let control = self.shared.sockets.control.clone();
        let (place, path, copying) = (place.clone(), path.to_vec(), following.clone());
        spawn("copy", move || {
            let mut copy = || {
                let mut files = Files::open(&control, &place, true)?;
                let stopper = files.stopper()?;
                match &mut *copying.lock().expect("never poisoned") {
                    Following::Open(open) => *open = Some(stopper),
                    Following::Closed => return Err(io::ErrorKind::Interrupted.into()),
                }
                let mut told = Instant::now();
                files.copy(&path, &to, |copied| {
                    if told.elapsed() >= TELL {
                        told = Instant::now();
                        on(Copy::Going {
                            files: copied.files,
                            bytes: copied.bytes,
                        });
                    }
                })
            };
            let result = copy();
            on(Copy::Ended(result));
        });
        Copying { following }
    }

    /// Makes a Linux machine and starts it, and tells how it goes, until it ends
    /// or the [`Making`] is dropped: then nothing of it stays, unless it was
    /// made already.
    pub fn make_machine(
        &self,
        machine: NewMachine,
        on: impl FnMut(Make) + Send + 'static,
    ) -> Making {
        let name = machine.name.clone();
        self.make(
            |client, tell| machines::create(client, machine, tell),
            move |client| machines::start(client, &name),
            on,
        )
    }

    /// Makes a whole computer and opens its window, and tells how it goes. Dropping the
    /// [`Making`] gives it up.
    pub fn make_computer(
        &self,
        computer: NewComputer,
        on: impl FnMut(Make) + Send + 'static,
    ) -> Making {
        let name = computer.name.clone();
        self.make(
            |client, tell| computers::create(client, computer, tell),
            move |client| computers::order(client, &name, Order::Show),
            on,
        )
    }

    fn make(
        &self,
        create: impl FnOnce(&mut Client, &mut dyn FnMut(MachineProgress)) -> io::Result<()>
        + Send
        + 'static,
        start: impl FnOnce(&mut Client) -> io::Result<()> + Send + 'static,
        mut on: impl FnMut(Make) + Send + 'static,
    ) -> Making {
        let following = Arc::new(Mutex::new(Following::default()));
        let control = self.shared.sockets.control.clone();
        let making = following.clone();
        spawn("machine", move || {
            let make = || {
                let mut client = connect_until(&control, &making)?;
                create(&mut client, &mut |progress| on(Make::Going(progress)))?;
                on(Make::Starting);
                // The first connection was for the making alone.
                start(&mut connect(&control)?)
            };
            let result = make();
            on(Make::Ended(result));
        });
        Making {
            _stop: Copying { following },
        }
    }

    /// Whether to keep [`Snapshot::cluster`] up to date. Kubernetes is only asked while
    /// somebody looks.
    pub fn watch_cluster(&self, watch: bool) {
        let mut state = self.shared.state();
        if std::mem::replace(&mut state.watches_cluster, watch) != watch {
            state.cluster = None;
            self.shared.news.notify_all();
        }
    }

    /// Turns Kubernetes on, and tells how it goes. Dropping the [`TurningOn`] gives it up.
    pub fn turn_on_kubernetes(&self, mut on: impl FnMut(TurnOn) + Send + 'static) -> TurningOn {
        let following = Arc::new(Mutex::new(Following::default()));
        let control = self.shared.sockets.control.clone();
        let asking = following.clone();
        spawn("kubernetes", move || {
            let result = connect_until(&control, &asking).and_then(|mut client| {
                kubernetes::turn_on(&mut client, |progress| on(TurnOn::Going(progress)))
            });
            on(TurnOn::Ended(result));
        });
        TurningOn {
            _stop: Copying { following },
        }
    }

    /// Asks what the cluster takes on the disk, if there is one, on a thread of its own, then
    /// calls `done` there. The engine is not woken for it.
    pub fn cluster_room(&self, done: impl FnOnce(io::Result<Option<Room>>) + Send + 'static) {
        let control = self.shared.sockets.control.clone();
        spawn("room", move || {
            done(connect(&control).and_then(|mut client| kubernetes::room(&mut client)));
        });
    }

    /// Asks what the engine's disk takes and holds, on a thread of its own, then calls `done`
    /// there. This wakes the engine.
    pub fn disk_use(&self, done: impl FnOnce(io::Result<DiskUse>) + Send + 'static) {
        let control = self.shared.sockets.control.clone();
        spawn("disk", move || {
            done(connect(&control).and_then(|mut client| compact::disk(&mut client)));
        });
    }

    /// Gives back what the engine's disk no longer needs, with a copy of it in the folder
    /// `copy` first, and tells how it goes. Dropping the [`Compacting`] ends it as long as the
    /// engine runs. Once that has stopped it goes on, and nobody hears how.
    pub fn compact(
        &self,
        copy: Option<PathBuf>,
        mut on: impl FnMut(Compaction) + Send + 'static,
    ) -> Compacting {
        let following = Arc::new(Mutex::new(Following::default()));
        let control = self.shared.sockets.control.clone();
        let asking = following.clone();
        spawn("compact", move || {
            let result = connect_until(&control, &asking).and_then(|mut client| {
                compact::run(&mut client, copy.as_deref(), |progress| {
                    on(Compaction::Going(progress));
                })
            });
            on(Compaction::Ended(result));
        });
        Compacting {
            _stop: Copying { following },
        }
    }

    /// Reads [`Snapshot::volume_sizes`] again. Every volume's files are added
    /// up for it, so it is only read when asked. With them, [`Snapshot::kept_volumes`].
    pub fn read_volume_sizes(&self) {
        let shared = self.shared.clone();
        shared.read_kept();
        spawn("sizes", move || {
            // To look is no reason to start the engine.
            let runs = shared.state().snapshot.engine == Some(EngineState::Running);
            let measured = runs.then(|| shared.sockets.measured()).flatten();
            let sizes = measured.map_or_else(
                || (shared.sockets.watched()).and_then(|engine| volume_sizes(&engine)),
                Ok,
            );
            // Without them, the lists do as before.
            if let Ok(sizes) = sizes {
                shared.update(|snapshot| {
                    let changed = *snapshot.volume_sizes != sizes;
                    snapshot.volume_sizes = Arc::new(sizes);
                    changed
                });
            }
        });
    }

    /// Follows what a container uses, a sample a second, until the
    /// [`Watching`] is dropped or the container stops.
    pub fn usage(&self, id: &str, mut on: impl FnMut(Usage) + Send + 'static) -> Watching {
        let watching = Arc::new(Mutex::new(None));
        let (sockets, weak, id) = (
            self.shared.sockets.clone(),
            Arc::downgrade(&watching),
            id.to_owned(),
        );
        spawn("usage", move || {
            let mut follow = || -> io::Result<()> {
                let engine = sockets.watched()?;
                let samples = engine.stream(
                    "GET",
                    &format!("/containers/{id}/stats"),
                    &[("stream", "1")],
                    Payload::Nothing,
                )?;
                match weak.upgrade() {
                    Some(stop) => {
                        *stop.lock().expect("never poisoned") = Some(samples.stopper()?);
                    }
                    None => return Ok(()),
                }
                for line in answer::lines(BufReader::new(samples)) {
                    let sample: Value = serde_json::from_slice(&line?).map_err(io::Error::other)?;
                    if let Some(usage) = Usage::read(&sample) {
                        on(usage);
                    }
                }
                Ok(())
            };
            // It ends with the container or the VM, whose states say it.
            let _ = follow();
        });
        Watching { _stop: watching }
    }

    /// Looks at what all the running containers use, every two seconds and on another
    /// computer every five, until the [`Looking`] is dropped. It looks away while the VM
    /// does not run or the computer is out of reach, and `on` hears nothing then.
    pub fn activity(&self, mut on: impl FnMut(Sample) + Send + 'static) -> Looking {
        let stop = Arc::new(Stop::default());
        let (shared, told) = (self.shared.clone(), stop.clone());
        spawn("activity", move || {
            let is_far = shared.is(|snapshot| snapshot.far.is_some());
            let every = if is_far {
                activity::FAR_EVERY
            } else {
                activity::EVERY
            };
            let mut looker: Option<Looker> = None;
            let mut begins = true;
            loop {
                let running: Option<Vec<_>> = {
                    let state = shared.state();
                    if state.closed {
                        return;
                    }
                    let now = &state.snapshot;
                    (now.engine == Some(EngineState::Running) && now.loaded).then(|| {
                        let up = now.containers.iter().filter(|one| one.state.is_up());
                        up.map(|container| container.id.clone()).collect()
                    })
                };
                let mut pause = every;
                match running {
                    None => {
                        looker = None;
                        // The connection is there in a moment, which costs nothing to see.
                        pause = if is_far { activity::FIRST } else { every };
                    }
                    Some(running) => {
                        let mut look = || -> io::Result<()> {
                            let looker = match &mut looker {
                                Some(looker) => looker,
                                // The first look only has what to compare to.
                                None => {
                                    (pause, begins) = (activity::FIRST, true);
                                    let engine = shared.sockets.watched()?;
                                    let control = shared.sockets.control.clone();
                                    let new = Looker::connect(engine, control, is_far)?;
                                    return looker.insert(new).look(&running, &told).map(drop);
                                }
                            };
                            let mut sample = looker.look(&running, &told)?;
                            sample.begins = std::mem::take(&mut begins);
                            on(sample);
                            Ok(())
                        };
                        // The VM froze or stopped, which its state says.
                        if look().is_err() {
                            looker = None;
                            pause = every;
                        }
                    }
                }
                if told.wait(pause) {
                    return;
                }
            }
        });
        Looking(stop)
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        let mut state = self.shared.state();
        state.closed = true;
        state.control = None;
        state.events = None;
        state.builds = None;
        state.cluster = None;
        state.kept = None;
        self.shared.news.notify_all();
    }
}

fn not_connected(computer: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        format!("there is no connection to {computer}"),
    )
}

/// What an error means that something met on another computer: without a connection nothing
/// was asked. Of an answer that was lost, [`answer`](crate::answer) says that nobody knows;
/// one that ends in its middle is of something that was not over.
pub fn lost(computer: Option<&str>, error: io::Error) -> io::Error {
    use io::ErrorKind::{BrokenPipe, ConnectionRefused, ConnectionReset, UnexpectedEof};
    let Some(computer) = computer else {
        return error;
    };
    match error.kind() {
        ConnectionRefused => not_connected(computer),
        // Those that say more than their kind have words of their own.
        kind @ (UnexpectedEof | ConnectionReset | BrokenPipe) if error.get_ref().is_none() => {
            let why = format!("the connection to {computer} was lost before it was over");
            io::Error::new(kind, why)
        }
        _ => error,
    }
}

/// Names the threads, for whoever debugs them.
fn spawn(name: &str, run: impl FnOnce() + Send + 'static) {
    thread::Builder::new()
        .name(format!("live-{name}"))
        .spawn(run)
        .expect("the system starts a thread");
}

impl Shared {
    fn new(
        sockets: Sockets,
        snapshot: Snapshot,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            sockets,
            changed: Box::new(changed),
            state: Mutex::new(State {
                snapshot,
                ..State::default()
            }),
            news: Condvar::new(),
        })
    }

    /// Has a thread do it until this is closed.
    fn follow(self: &Arc<Self>, name: &str, follow: fn(&Self)) {
        let shared = self.clone();
        spawn(name, move || follow(&shared));
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("never poisoned")
    }

    /// Changes the snapshot and tells everyone, when `change` says that it
    /// did something.
    fn update(&self, change: impl FnOnce(&mut Snapshot) -> bool) {
        let mut state = self.state();
        if state.closed || !change(&mut state.snapshot) {
            return;
        }
        self.news.notify_all();
        drop(state);
        (self.changed)();
    }

    /// Waits until `ready`, or for `timeout`. False once this is closed.
    fn wait(&self, timeout: Option<Duration>, ready: impl Fn(&Snapshot) -> bool) -> bool {
        self.wait_until(timeout, |state| ready(&state.snapshot))
    }

    fn wait_until(&self, timeout: Option<Duration>, ready: impl Fn(&State) -> bool) -> bool {
        let state = self.state();
        let waiting = |state: &mut State| !state.closed && !ready(state);
        let state = match timeout {
            Some(timeout) => {
                self.news
                    .wait_timeout_while(state, timeout, waiting)
                    .expect("never poisoned")
                    .0
            }
            None => self
                .news
                .wait_while(state, waiting)
                .expect("never poisoned"),
        };
        !state.closed
    }

    fn follow_daemon(&self) {
        let mut retry = RETRY.0;
        loop {
            let ended = self.daemon_session(&mut retry);
            // Where it cannot start, that is what the user has to know.
            let wrong = Paths::current().and_then(|paths| config::check(&paths).err());
            let problem = wrong.or(ended.err()).map(|error| error.to_string());
            self.set_engine(None, problem);
            if !self.wait(Some(retry), |_| false) {
                return;
            }
            retry = (retry * 2).min(RETRY.1);
        }
    }

    /// One connection to the daemon, to its end. No daemon is not an error:
    /// hideCore is off.
    fn daemon_session(&self, retry: &mut Duration) -> io::Result<()> {
        let Some(mut client) = Client::connect(&self.sockets.control)? else {
            return Ok(());
        };
        {
            let mut state = self.state();
            if state.closed {
                return Ok(());
            }
            state.control = Some(client.stopper()?);
        }
        client.watch()?;
        loop {
            match client.next_status() {
                Ok(status) => {
                    *retry = RETRY.0;
                    self.update(|snapshot| {
                        let changed = snapshot.domains != status.domains
                            || snapshot.https != status.https
                            || snapshot.lost_ports != status.lost_ports
                            || snapshot.no_windows != status.no_windows
                            || snapshot.fell != status.fell
                            || snapshot.machines_trouble != status.machines_trouble
                            || snapshot.room != status.room
                            || snapshot.config != status.config
                            || snapshot.compacting != status.compacting
                            || snapshot.kubernetes != status.kubernetes
                            || snapshot.usb != status.usb
                            || *snapshot.lacking != status.lacking
                            || *snapshot.machines != status.machines
                            || *snapshot.computers != status.computers;
                        snapshot.machines = Arc::new(status.machines);
                        snapshot.computers = Arc::new(status.computers);
                        snapshot.domains = status.domains;
                        snapshot.https = status.https;
                        snapshot.lost_ports = status.lost_ports;
                        snapshot.no_windows = status.no_windows;
                        snapshot.fell = status.fell;
                        snapshot.machines_trouble = status.machines_trouble;
                        snapshot.room = status.room;
                        snapshot.config = status.config;
                        snapshot.compacting = status.compacting;
                        snapshot.kubernetes = status.kubernetes;
                        snapshot.usb = status.usb;
                        snapshot.lacking = Arc::new(status.lacking);
                        changed
                    });
                    self.set_engine(Some(status.state), status.waits);
                }
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                Err(error) => return Err(error),
            }
        }
    }

    /// Another computer is reached now, or no longer.
    fn set_connection(&self, connection: Connection) {
        let is_there = connection == Connection::Connected;
        if !is_there {
            let mut state = self.state();
            state.events = None;
            state.builds = None;
            drop(state);
            // It may be a newer one when it is back.
            self.sockets.known.forget();
        }
        self.update(|snapshot| {
            let was_there = snapshot.engine.is_some();
            snapshot.engine = is_there.then_some(EngineState::Running);
            snapshot.problem = None;
            let Some(far) = &mut snapshot.far else {
                return false;
            };
            if is_there {
                far.seen = None;
            } else if was_there {
                far.seen = Some(Time::now().secs);
            }
            far.connection = connection;
            true
        });
    }

    fn set_engine(&self, engine: Option<EngineState>, problem: Option<String>) {
        if !engine.is_some_and(EngineState::is_up) {
            // Whatever the daemon does with the connection.
            let mut state = self.state();
            state.events = None;
            state.builds = None;
        }
        self.update(|snapshot| {
            if snapshot.engine == engine && snapshot.problem == problem {
                return false;
            }
            snapshot.engine = engine;
            snapshot.problem = problem;
            if engine.is_none() {
                snapshot.config = None;
                for machine in Arc::make_mut(&mut snapshot.machines) {
                    machine.without_the_vm();
                }
            }
            if !engine.is_some_and(EngineState::is_up)
                && snapshot.containers.iter().any(|one| one.state.is_up())
            {
                // Nothing runs in a VM that does not.
                for container in Arc::make_mut(&mut snapshot.containers) {
                    if container.state.is_up() {
                        container.state = ContainerState::Exited;
                        container.health = None;
                        container.ports.clear();
                    }
                }
            }
            if !engine.is_some_and(EngineState::is_up)
                && snapshot
                    .builds
                    .iter()
                    .any(|one| one.state == BuildState::Running)
            {
                for build in Arc::make_mut(&mut snapshot.builds) {
                    if build.state == BuildState::Running {
                        build.state = BuildState::Cancelled;
                    }
                }
            }
            true
        });
    }

    /// Keeps the builds up to date while the VM runs. An engine that does not
    /// tell them has none: nothing else depends on it.
    fn follow_builds(&self) {
        let running = |snapshot: &Snapshot| snapshot.engine == Some(EngineState::Running);
        while self.wait(None, running) {
            let ended = self.builds_session();
            self.state().builds = None;
            let unknown = ended.is_err_and(|error| error.kind() == io::ErrorKind::NotFound);
            self.update(|snapshot| std::mem::replace(&mut snapshot.no_builds, unknown) != unknown);
            let pause = (!unknown).then_some(RETRY.1);
            if !self.wait(pause, |snapshot| !running(snapshot)) {
                return;
            }
        }
    }

    /// Keeps what runs in the cluster up to date while somebody looks.
    fn follow_cluster(&self) {
        let wanted = |state: &State| state.watches_cluster && state.snapshot.engine.is_some();
        while self.wait_until(None, wanted) {
            let ended = self.cluster_session();
            self.state().cluster = None;
            // What was seen last may have gone since.
            let problem = ended.err().map(|error| error.to_string());
            self.see_cluster(Contents {
                problem: problem.filter(|_| wanted(&self.state())),
                ..Contents::default()
            });
            if !self.wait_until(Some(RETRY.1), |state| !wanted(state)) {
                return;
            }
        }
    }

    /// Has the snapshots of volumes read again, once the engine runs.
    fn read_kept(&self) {
        self.state().kept_are_old = true;
        self.news.notify_all();
    }

    fn follow_kept(&self) {
        let wanted = |state: &State| {
            state.kept_are_old && state.snapshot.engine == Some(EngineState::Running)
        };
        while self.wait_until(None, wanted) {
            self.state().kept_are_old = false;
            let all = self.kept_volumes();
            self.state().kept = None;
            // An engine that is older has none.
            if let Ok(all) = all {
                self.update(|snapshot| {
                    let changed = *snapshot.kept_volumes != all;
                    snapshot.kept_volumes = Arc::new(all);
                    changed
                });
            }
        }
    }

    fn kept_volumes(&self) -> io::Result<Vec<KeptVolume>> {
        let mut client = connect(&self.sockets.control)?;
        let stopper = client.stopper()?;
        {
            let mut state = self.state();
            if state.closed {
                return Err(io::ErrorKind::Interrupted.into());
            }
            state.kept = Some(stopper);
        }
        volume_snapshots::kept(&mut client)
    }

    fn cluster_session(&self) -> io::Result<()> {
        let mut client = connect(&self.sockets.control)?;
        {
            let mut state = self.state();
            if state.closed || !state.watches_cluster {
                return Ok(());
            }
            state.cluster = Some(client.stopper()?);
        }
        let version = client.version().to_owned();
        let mut answer = client.ask(&ClientMessage::WatchKubernetes);
        loop {
            match answer {
                Ok(ServerMessage::Cluster(contents)) => self.see_cluster(contents),
                Ok(_) => return Err(io::Error::other("an unexpected answer")),
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                // One from before an update knows nothing of this.
                Err(error) => return Err(Client::outdated(&version).unwrap_or(error)),
            }
            answer = client.next_message();
        }
    }

    fn see_cluster(&self, contents: Contents) {
        self.update(|snapshot| {
            let changed = *snapshot.cluster != contents;
            snapshot.cluster = Arc::new(contents);
            changed
        });
    }

    fn builds_session(&self) -> io::Result<()> {
        let engine = self.sockets.watched()?;
        let open = |stopper| {
            let mut state = self.state();
            // Dropped here, it ends the call at once.
            if !state.closed && state.snapshot.engine == Some(EngineState::Running) {
                state.builds = Some(stopper);
            }
        };
        let show = |builds: Vec<Build>| {
            self.update(|snapshot| {
                let changed = *snapshot.builds != builds;
                snapshot.builds = Arc::new(builds);
                changed
            });
            true
        };
        let history = History::read(&engine, open)?;
        show(history.list());
        history.follow(&engine, open, show)
    }

    fn follow_build(&self, id: &str, building: &BuildingShared) {
        let open = |stopper| {
            // Dropped here, it ends the call at once.
            if let Following::Open(open) = &mut *building.following() {
                *open = Some(stopper);
            }
        };
        let result = self.sockets.watched().and_then(|engine| {
            Progress::follow(&engine, id, open, |news| {
                building.progress().take(news);
                (self.changed)();
                true
            })
        });
        building.progress().end(result);
        (self.changed)();
    }

    /// Has a paused engine go on, for what the user just opened: that is use of it, and takes a few
    /// milliseconds. One that sleeps goes on sleeping, and so does one that waits for room.
    fn resume(&self) {
        let paused = |snapshot: &Snapshot| {
            snapshot.engine == Some(EngineState::Frozen) && snapshot.room != RoomLeft::None
        };
        if self.is(paused) {
            // If that fails, what is asked next says so.
            let _ = act(&self.sockets, Action::StartEngine);
        }
    }

    fn follow_docker(&self) {
        let mut retry = RETRY.0;
        while self.wait(None, |snapshot| {
            snapshot.engine == Some(EngineState::Running) || snapshot.is_unread()
        }) {
            let begun = Instant::now();
            if self.state().snapshot.is_unread() {
                let resumed = act(&self.sockets, Action::StartEngine);
                if let Err(error) = &resumed {
                    let problem = Some(error.to_string());
                    self.update(|snapshot| {
                        let new = snapshot.is_unread() && snapshot.problem != problem;
                        if new {
                            snapshot.problem = problem;
                        }
                        new
                    });
                }
                // The daemon says by itself that it runs.
                let limit = if resumed.is_ok() { RETRY.1 } else { retry };
                if !self.wait(Some(limit), |snapshot| !snapshot.is_unread()) {
                    return;
                }
                if resumed.is_err() {
                    retry = (retry * 2).min(RETRY.1);
                }
                continue;
            }
            let ended = self.docker_session();
            self.state().events = None;
            self.sockets.known.forget();
            if begun.elapsed() > RETRY.1 {
                retry = RETRY.0;
            }
            // The VM may have just stopped, and the daemon is about to say so.
            if !self.wait(Some(retry), |snapshot| {
                snapshot.engine != Some(EngineState::Running)
            }) {
                return;
            }
            retry = (retry * 2).min(RETRY.1);
            if let Err(error) = ended {
                self.update(|snapshot| {
                    let running = snapshot.engine == Some(EngineState::Running);
                    let problem = running.then(|| format!("Docker: {error}"));
                    let new = running && snapshot.problem != problem;
                    if new {
                        snapshot.problem = problem;
                    }
                    new
                });
            }
        }
    }

    /// One stream of Docker's events, to its end, with the lists read again
    /// for what they touch.
    fn docker_session(&self) -> io::Result<()> {
        let engine = self.sockets.watched()?;
        let kinds = json!({ "type": Kind::ALL.iter().map(|kind| kind.name()).collect::<Vec<_>>() })
            .to_string();
        // Before the lists, or a change in between would be missed.
        let events = engine.stream("GET", "/events", &[("filters", &kinds)], Payload::Nothing)?;
        {
            let mut state = self.state();
            if state.closed || state.snapshot.engine != Some(EngineState::Running) {
                return Ok(());
            }
            state.events = Some(events.stopper()?);
        }
        let (tell, told) = mpsc::channel();
        spawn("events", move || {
            let mut falls = Falls::default();
            for line in answer::lines(BufReader::new(events)) {
                let Ok(event) = line.map(|line| serde_json::from_slice(&line).unwrap_or_default())
                else {
                    return;
                };
                let fall = falls.hear(&event).map(News::Fell);
                for one in fall
                    .into_iter()
                    .chain(touched(&event).into_iter().map(News::Touched))
                {
                    if tell.send(one).is_err() {
                        return;
                    }
                }
            }
        });
        let mut stale = Stale::all();
        let hear = |news, stale: &mut Stale| match news {
            News::Touched(touched) => stale.add(touched),
            News::Fell(fall) => self.fell(fall),
        };
        loop {
            self.read_stale(&engine, &stale)?;
            // The containers are still to be read once more, now or with what comes first.
            stale.read();
            let mut next = told.recv_timeout(SETTLE);
            if next == Err(RecvTimeoutError::Timeout) {
                if !stale.is_empty() {
                    self.read_stale(&engine, &stale)?;
                    stale.settled();
                }
                next = told.recv().map_err(RecvTimeoutError::from);
            }
            let Ok(first) = next else {
                return Ok(());
            };
            hear(first, &mut stale);
            let deadline = Instant::now() + GATHER.1;
            while Instant::now() < deadline {
                match told.recv_timeout(GATHER.0) {
                    Ok(one) => hear(one, &mut stale),
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                };
            }
        }
    }

    fn fell(&self, fall: Fall) {
        self.update(|snapshot| {
            // What ends with the engine did not fall.
            let runs = snapshot.engine == Some(EngineState::Running);
            if runs {
                let falls = Arc::make_mut(&mut snapshot.falls);
                let number = falls.last().map_or(1, |last| last.number + 1);
                falls.push(Fall { number, ..fall });
                falls.drain(..falls.len().saturating_sub(falls::MOST));
            }
            runs
        });
    }

    fn read_stale(&self, engine: &Engine, stale: &Stale) -> io::Result<()> {
        if stale.is_few() && self.is(|snapshot| snapshot.all.containers.is_none()) {
            self.read_containers(engine, stale)?;
            let others = stale.lists.iter().copied();
            let others = others.filter(|kind| *kind != Kind::Container).collect();
            return self.read_lists(engine, &others);
        }
        self.read_lists(engine, &stale.lists)
    }

    /// Reads those of the containers again that something happened to. Docker takes some
    /// milliseconds for each it tells of, which for hundreds are seconds.
    fn read_containers(&self, engine: &Engine, stale: &Stale) -> io::Result<()> {
        let mut new = Vec::new();
        if !stale.containers.is_empty() {
            let these = json!({ "id": stale.containers }).to_string();
            let (path, all) = Kind::Container.path();
            let query = [all, &[("filters", &*these)]].concat();
            new = array(&engine.get(path, &query)?)
                .iter()
                .map(Container::read)
                .collect();
        }
        self.update(|snapshot| {
            if !snapshot.engine.is_some_and(EngineState::is_up) {
                return false;
            }
            leave_projects(&mut new, &snapshot.images);
            let now = stale.put(&snapshot.containers, new);
            let all = &mut snapshot.all.containers;
            replace(&mut snapshot.containers, all, Some(now))
        });
        Ok(())
    }

    fn read_lists(&self, engine: &Engine, kinds: &BTreeSet<Kind>) -> io::Result<()> {
        if kinds.is_empty() {
            return Ok(());
        }
        // At once: each is a way there and back, which may be long.
        let answers: io::Result<Vec<_>> = thread::scope(|scope| {
            let ask = |kind: Kind| {
                let (path, query) = kind.path();
                Ok((kind, engine.get(path, query)?))
            };
            let mut kinds = kinds.iter().copied();
            let first = kinds.next();
            let others: Vec<_> = kinds.map(|kind| scope.spawn(move || ask(kind))).collect();
            let others = others
                .into_iter()
                .map(|one| one.join().expect("only asks Docker"));
            first.map(ask).into_iter().chain(others).collect()
        });
        let mut lists = Lists::default();
        if kinds.contains(&Kind::Volume) {
            self.read_kept();
        }
        for (kind, list) in answers? {
            match kind {
                Kind::Container => {
                    lists.containers = Some(read(&list, Container::read, |one| one.name.clone()));
                }
                Kind::Image => {
                    lists.images = Some(read(&list, Image::read, |one| {
                        // Those without a name come last.
                        (one.tags.is_empty(), one.tags.clone())
                    }));
                }
                Kind::Volume => {
                    lists.volumes =
                        Some(read(&list["Volumes"], Volume::read, |one| one.name.clone()));
                }
                Kind::Network => {
                    lists.networks = Some(read(&list, Network::read, |one| one.name.clone()));
                }
            }
        }
        self.update(|snapshot| {
            // Too late: the VM stopped, and `set_engine` had the last word.
            if !snapshot.engine.is_some_and(EngineState::is_up) {
                return false;
            }
            let first = !std::mem::replace(&mut snapshot.loaded, true);
            let healed = snapshot.problem.take().is_some();
            let mut changed = first || healed;
            if let Some(containers) = &mut lists.containers {
                let images = lists.images.as_ref().unwrap_or(&snapshot.images);
                leave_projects(containers, images);
            }
            let all = &mut snapshot.all;
            changed |= replace(
                &mut snapshot.containers,
                &mut all.containers,
                lists.containers,
            );
            changed |= replace(&mut snapshot.images, &mut all.images, lists.images);
            changed |= replace(&mut snapshot.volumes, &mut all.volumes, lists.volumes);
            changed |= replace(&mut snapshot.networks, &mut all.networks, lists.networks);
            changed
        });
        Ok(())
    }

    fn follow_logs(&self, source: &LogSource, logs: &Weak<LogsShared>) {
        let mut last = None;
        let running = |snapshot: &Snapshot| {
            snapshot.engine == Some(EngineState::Running)
                && snapshot
                    .container(&source.id)
                    .is_some_and(|container| container.state.is_up())
        };
        // At first even of a container that is stopped; then again whenever
        // it runs.
        let mut ready = self.wait(None, |snapshot| {
            snapshot.engine == Some(EngineState::Running)
        });
        while ready {
            let result = self.log_session(source, &mut last, logs);
            let Some(shared) = logs.upgrade() else {
                return;
            };
            shared.lines().problem = match result {
                // The connection goes with the VM.
                Err(error) if error.kind() != io::ErrorKind::UnexpectedEof => {
                    Some(error.to_string())
                }
                _ => None,
            };
            drop(shared);
            (self.changed)();
            // The list says a moment later that the container stopped.
            ready = self.wait(Some(RETRY.0), |_| false);
            while ready && !self.is(running) {
                if logs.strong_count() == 0 {
                    return;
                }
                ready = self.wait(Some(RETRY.1), running);
            }
        }
    }

    fn is(&self, what: impl Fn(&Snapshot) -> bool) -> bool {
        what(&self.state().snapshot)
    }

    /// One stream of a container's output, from after `last`, to its end.
    fn log_session(
        &self,
        source: &LogSource,
        last: &mut Option<Time>,
        logs: &Weak<LogsShared>,
    ) -> io::Result<()> {
        let engine = Engine::connect(&self.sockets.watch)?;
        let id = &source.id;
        let terminal = details(&engine, id)?.terminal;
        let since = last.map(|time| format!("{}.{:09}", time.secs, time.nanos));
        let mut query = vec![
            ("follow", "1"),
            ("stdout", "1"),
            ("stderr", "1"),
            ("timestamps", "1"),
            ("tail", source.tail.as_str()),
        ];
        if let Some(since) = &since {
            query.push(("since", since));
        }
        let output = engine.stream(
            "GET",
            &format!("/containers/{id}/logs"),
            &query,
            Payload::Nothing,
        )?;
        match logs.upgrade() {
            Some(logs) if logs.stop(id, output.stopper()?) => {}
            _ => return Ok(()),
        }
        let mut lines = Lines::new(source.name.clone());
        let before = *last;
        let mut add = |new: Vec<LogLine>| -> io::Result<()> {
            // `since` includes its own moment.
            let new: Vec<_> = new
                .into_iter()
                .filter(|line| line.time.is_none() || line.time > before)
                .collect();
            if new.is_empty() {
                return Ok(());
            }
            *last = new.iter().filter_map(|line| line.time).max().max(*last);
            let logs = logs.upgrade().ok_or(io::ErrorKind::UnexpectedEof)?;
            logs.lines().add(new);
            (self.changed)();
            Ok(())
        };
        let mut reader = BufReader::with_capacity(64 * 1024, output);
        if terminal {
            loop {
                let bytes = reader.fill_buf()?;
                if bytes.is_empty() {
                    break;
                }
                let new = lines.push(false, bytes);
                let read = bytes.len();
                reader.consume(read);
                add(new)?;
            }
        } else {
            Frames::new(reader).read(|is_error, bytes| add(lines.push(is_error, bytes)))?;
        }
        add(lines.finish())
    }
}

/// One container whose output is followed.
struct LogSource {
    id: String,
    name: Arc<str>,
    /// How many of its past lines to ask for.
    tail: String,
}

#[derive(Default)]
struct Lists {
    containers: Option<Vec<Container>>,
    images: Option<Vec<Image>>,
    volumes: Option<Vec<Volume>>,
    networks: Option<Vec<Network>>,
}

/// Puts a list just read in the snapshot, or its first items, and in `all` how many it had.
/// False when it is the same.
fn replace<T: PartialEq>(
    current: &mut Arc<Vec<T>>,
    all: &mut Option<usize>,
    new: Option<Vec<T>>,
) -> bool {
    let Some(mut new) = new else {
        return false;
    };
    let count = (new.len() > MOST_ITEMS).then_some(new.len());
    new.truncate(MOST_ITEMS);
    let changed = **current != new || *all != count;
    if changed {
        (*current, *all) = (Arc::new(new), count);
    }
    changed
}

fn read<T, K: Ord>(list: &Value, read: impl Fn(&Value) -> T, key: impl Fn(&T) -> K) -> Vec<T> {
    let mut list: Vec<_> = array(list).iter().map(read).collect();
    list.sort_by_cached_key(key);
    list
}

/// What Docker's events are about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Container,
    Image,
    Volume,
    Network,
}

impl Kind {
    const ALL: &[Self] = &[Self::Container, Self::Image, Self::Volume, Self::Network];

    /// Where its list is, and what to ask for there.
    fn path(self) -> (&'static str, &'static [(&'static str, &'static str)]) {
        match self {
            Self::Container => ("/containers/json", &[("all", "1")]),
            Self::Image => ("/images/json", &[]),
            Self::Volume => ("/volumes", &[]),
            Self::Network => ("/networks", &[]),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Container => "container",
            Self::Image => "image",
            Self::Volume => "volume",
            Self::Network => "network",
        }
    }
}

/// What an event says.
#[derive(Debug, PartialEq, Eq)]
enum News {
    Touched(Touched),
    Fell(Fall),
}

/// What an event changes.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Touched {
    List(Kind),
    /// Only this one of the containers.
    Container(String),
    /// It is no more.
    Gone(String),
}

/// What is to be read again.
#[derive(Debug, Default, PartialEq, Eq)]
struct Stale {
    lists: BTreeSet<Kind>,
    containers: BTreeSet<String>,
    gone: BTreeSet<String>,
    /// An image changed since all containers were read. Each has the name of its image, which
    /// may be another one's by now.
    images: bool,
}

impl Stale {
    /// Of more than these the whole list is read: each makes the question longer.
    const FEW: usize = 100;

    fn all() -> Self {
        Self {
            lists: Kind::ALL.iter().copied().collect(),
            ..Self::default()
        }
    }

    fn add(&mut self, touched: Touched) {
        match touched {
            Touched::List(kind) => {
                self.images |= kind == Kind::Image;
                self.lists.insert(kind);
            }
            Touched::Container(id) => {
                self.containers.insert(id);
            }
            Touched::Gone(id) => {
                self.containers.remove(&id);
                self.gone.insert(id);
            }
        }
        if !self.containers.is_empty() && (self.images || self.containers.len() > Self::FEW) {
            self.lists.insert(Kind::Container);
        }
    }

    /// Whether the containers can be read one by one, those that there are to read.
    fn is_few(&self) -> bool {
        !self.lists.contains(&Kind::Container)
            && !(self.containers.is_empty() && self.gone.is_empty())
    }

    fn is_empty(&self) -> bool {
        self.lists.is_empty() && self.containers.is_empty()
    }

    /// All of it was read. The containers will be once more.
    fn read(&mut self) {
        if self.lists.contains(&Kind::Container) {
            self.images = false;
        }
        self.lists.retain(|kind| *kind == Kind::Container);
        self.gone.clear();
    }

    /// Those were, too.
    fn settled(&mut self) {
        self.lists.clear();
        self.containers.clear();
    }

    /// `before`, with what was read of these containers.
    fn put(&self, before: &[Container], new: Vec<Container>) -> Vec<Container> {
        let is_stale = |id: &String| self.containers.contains(id) || self.gone.contains(id);
        let others = before.iter().filter(|one| !is_stale(&one.id)).cloned();
        let new = new.into_iter();
        let new = new.filter(|one| self.containers.contains(&one.id));
        let mut now: Vec<_> = others.chain(new).collect();
        now.sort_by_cached_key(|one| one.name.clone());
        now
    }
}

/// Takes what an action deleted out of the lists. False if it deleted nothing in them.
fn forget(snapshot: &mut Snapshot, action: &Action) -> bool {
    fn without<T: Clone>(list: &mut Arc<Vec<T>>, is_it: impl Fn(&T) -> bool) -> bool {
        let there = list.iter().any(&is_it);
        if there {
            Arc::make_mut(list).retain(|one| !is_it(one));
        }
        there
    }
    match action {
        Action::RemoveContainer(id) => without(&mut snapshot.containers, |one| one.id == *id),
        Action::RemoveImage(names) => without(&mut snapshot.images, |one| {
            one.tags == *names || one.tags.is_empty() && *names == [&*one.id]
        }),
        Action::RemoveVolume(name) => without(&mut snapshot.volumes, |one| one.name == *name),
        Action::RemoveVolumeAndSnapshots(name, snapshots) => {
            let gone = without(&mut snapshot.volumes, |one| one.name == *name);
            without_snapshots(snapshot, name, snapshots) || gone
        }
        Action::ForgetVolumeSnapshots(name, snapshots) => {
            without_snapshots(snapshot, name, snapshots)
        }
        Action::RemoveNetwork(name) => without(&mut snapshot.networks, |one| {
            one.id == *name || one.name == *name
        }),
        _ => false,
    }
}

fn without_snapshots(snapshot: &mut Snapshot, volume: &str, gone: &[String]) -> bool {
    let all = Arc::make_mut(&mut snapshot.kept_volumes);
    let Some(kept) = all.iter_mut().find(|one| one.volume == volume) else {
        return false;
    };
    let is_gone = |name: &String| gone.contains(name);
    kept.snapshots.retain(|one| !is_gone(&one.snapshot.name));
    all.retain(|one| !one.snapshots.is_empty());
    true
}

/// What an event changes in the lists, if anything. A health check alone makes three
/// events that change nothing, every few seconds.
fn touched(event: &Value) -> Vec<Touched> {
    let kind = text(&event["Type"]);
    let action = text(&event["Action"]);
    let idle = [
        "exec_", "attach", "detach", "resize", "top", "copy", "export",
    ];
    if idle.iter().any(|prefix| action.starts_with(prefix)) {
        return Vec::new();
    }
    let actor = &event["Actor"];
    let container = |id: &Value| match text(id) {
        id if id.is_empty() => Touched::List(Kind::Container),
        id if kind == Kind::Container.name() && action == "destroy" => Touched::Gone(id),
        id => Touched::Container(id),
    };
    // Which networks a container is in is in the list of the containers.
    if kind == Kind::Network.name() && matches!(action.as_str(), "connect" | "disconnect") {
        let container = container(&actor["Attributes"]["container"]);
        return vec![container, Touched::List(Kind::Network)];
    }
    match Kind::ALL.iter().find(|one| one.name() == kind) {
        Some(Kind::Container) => vec![container(&actor["ID"])],
        Some(kind) => vec![Touched::List(*kind)],
        None => Vec::new(),
    }
}

fn details(engine: &Engine, id: &str) -> io::Result<Details> {
    engine
        .get(&format!("/containers/{id}/json"), &[])
        .map(|value| Details::read(&value))
}

fn act(sockets: &Sockets, action: Action) -> io::Result<()> {
    if let Action::OpenShell(mut place) = action {
        if let shell::Place::There(there) = &mut place {
            there.find_shell(&sockets.engine()?);
        }
        let paths = Paths::current().ok_or_else(|| io::Error::other("there is no home folder"))?;
        // Without a file it can read, the system's own terminal still does.
        let config = Config::load(&paths).unwrap_or_default();
        let terminal = config.app.terminal.as_deref();
        return shell::open(&place, &paths, terminal);
    }
    let action = &action;
    if let Action::StartEngine | Action::StopEngine = action {
        let mut client = Client::connect(&sockets.control)?
            .ok_or_else(|| io::Error::other("hideCore is not running"))?;
        let message = if *action == Action::StartEngine {
            ClientMessage::Start
        } else {
            ClientMessage::Stop
        };
        return client.ask(&message).map(drop);
    }
    let machine = |ask: &dyn Fn(&mut Client) -> io::Result<()>| {
        let client = Client::connect(&sockets.control)?;
        ask(&mut client.ok_or_else(|| io::Error::other("hideCore is not running"))?)
    };
    match action {
        Action::StartMachine(name) => return machine(&|client| machines::start(client, name)),
        Action::StopMachine(name) => return machine(&|client| machines::stop(client, name)),
        Action::RestartMachine(name) => {
            return machine(&|client| {
                machines::stop(client, name)?;
                machines::start(client, name)
            });
        }
        Action::DeleteMachine(name) => return machine(&|client| machines::delete(client, name)),
        Action::SetMachine(name, choices) => {
            return machine(&|client| machines::choose(client, name, choices.clone()));
        }
        Action::AllowCommands(name, on) => {
            return machine(&|client| machines::allow_commands(client, name, *on));
        }
        Action::ForgetSnapshot(name, snapshot) => {
            return machine(&|client| machines::forget(client, name, snapshot));
        }
        Action::ForgetVolumeSnapshots(volume, snapshots) => {
            return machine(&|client| volume_snapshots::forget_all(client, volume, snapshots));
        }
        Action::RemoveVolumeAndSnapshots(volume, snapshots) => {
            (sockets.engine()?).delete(&format!("/volumes/{volume}"), &[])?;
            return machine(&|client| volume_snapshots::forget_all(client, volume, snapshots));
        }
        Action::OrderComputer(name, order) => {
            return machine(&|client| computers::order(client, name, *order));
        }
        Action::SetComputer(name, choices) => {
            return machine(&|client| computers::choose(client, name, choices.clone()));
        }
        Action::DeleteComputer(name) => return machine(&|client| computers::delete(client, name)),
        Action::TurnOffKubernetes => return machine(&kubernetes::turn_off),
        Action::DeleteKubernetes => return machine(&kubernetes::delete),
        Action::WantUsb(on) => return machine(&|client| usb::want(client, *on)),
        Action::GiveDevice(id, given) => {
            return machine(&|client| usb::give(client, id, *given));
        }
        Action::DeletePod {
            namespace,
            name,
            id,
        } => return machine(&|client| kubernetes::delete_pod(client, namespace, name, id)),
        _ => {}
    }
    let engine = sockets.engine()?;
    let container = |id: &str, what: &str| {
        engine
            .post(&format!("/containers/{id}/{what}"), &[], Payload::Nothing)
            .map(drop)
    };
    match action {
        Action::StartEngine
        | Action::StopEngine
        | Action::OpenShell(_)
        | Action::StartMachine(_)
        | Action::StopMachine(_)
        | Action::RestartMachine(_)
        | Action::DeleteMachine(_)
        | Action::SetMachine(..)
        | Action::AllowCommands(..)
        | Action::ForgetSnapshot(..)
        | Action::ForgetVolumeSnapshots(..)
        | Action::RemoveVolumeAndSnapshots(..)
        | Action::OrderComputer(..)
        | Action::SetComputer(..)
        | Action::DeleteComputer(_)
        | Action::TurnOffKubernetes
        | Action::DeleteKubernetes
        | Action::WantUsb(_)
        | Action::GiveDevice(..)
        | Action::DeletePod { .. } => {
            unreachable!("done above")
        }
        Action::StartContainer(id) => container(id, "start"),
        Action::StopContainer(id) => container(id, "stop"),
        Action::RestartContainer(id) => container(id, "restart"),
        Action::UnpauseContainer(id) => container(id, "unpause"),
        Action::RemoveContainer(id) => {
            engine.delete(&format!("/containers/{id}"), &[("force", "1")])
        }
        Action::StartProject(name) => start_project(&engine, &project(&engine, name)?),
        Action::StopProject(name) => stop_project(&engine, &project(&engine, name)?),
        Action::RestartProject(name) => {
            let project = project(&engine, name)?;
            stop_project(&engine, &project)?;
            start_project(&engine, &project)
        }
        Action::RemoveProject(name) => {
            let project = project(&engine, name)?;
            stop_project(&engine, &project)?;
            together(&project.containers.iter().collect::<Vec<_>>(), |one| {
                engine.delete(&format!("/containers/{}", one.id), &[("force", "1")])
            })?;
            for network in array(&engine.get("/networks", &[("filters", &of_project(name))])?) {
                engine.delete(&format!("/networks/{}", text(&network["Id"])), &[])?;
            }
            Ok(())
        }
        Action::RemoveImage(names) => names
            .iter()
            .try_for_each(|name| engine.delete(&format!("/images/{name}"), &[])),
        Action::RemoveVolume(name) => engine.delete(&format!("/volumes/{name}"), &[]),
        Action::RemoveBuild(id) => builds::remove(&engine, id),
        Action::RemoveNetwork(id) => engine.delete(&format!("/networks/{id}"), &[]),
    }
}

fn of_project(name: &str) -> String {
    json!({ "label": [format!("com.docker.compose.project={name}")] }).to_string()
}

/// A project as Docker has it now.
fn project(engine: &Engine, name: &str) -> io::Result<Project> {
    let query = [("all", "1"), ("filters", &of_project(name))];
    let list = engine.get("/containers/json", &query)?;
    let mut containers: Vec<_> = array(&list).iter().map(Container::read).collect();
    let images: Vec<_> = array(&engine.get("/images/json", &[])?)
        .iter()
        .map(Image::read)
        .collect();
    leave_projects(&mut containers, &images);
    Project::all(&containers)
        .pop()
        .ok_or_else(|| io::Error::other("it has no containers any more"))
}

/// How long a service may take to be healthy, or to finish, before those that
/// need it are given up. Compose has no limit; a window that waits for ever
/// tells nobody what is wrong.
const PATIENCE: Duration = Duration::from_secs(5 * 60);
/// How often to look, as Compose does.
const LOOK: Duration = Duration::from_millis(500);

/// Starts a project's services, each once those it needs are as its file asks:
/// started, healthy or finished. Compose does not write down which of them the
/// file calls optional, so none is.
fn start_project(engine: &Engine, project: &Project) -> io::Result<()> {
    for step in &project.steps() {
        let services: Vec<_> = step
            .iter()
            .copied()
            .filter(|one| !one.is_one_off())
            .collect();
        together(&services, |one| {
            for (service, condition) in one.depends_on() {
                let needed = project.containers.iter().filter(|other| {
                    other.service() == Some(service) && !other.is_one_off() && other.id != one.id
                });
                for other in needed {
                    wait_for(engine, other, condition, PATIENCE)?;
                }
            }
            engine
                .post(
                    &format!("/containers/{}/start", one.id),
                    &[],
                    Payload::Nothing,
                )
                .map(drop)
        })?;
    }
    Ok(())
}

/// Waits until `needed` has reached `condition`. The error is that it will
/// not, or did not within `patience`.
fn wait_for(
    engine: &Engine,
    needed: &Container,
    condition: Condition,
    patience: Duration,
) -> io::Result<()> {
    let deadline = Instant::now() + patience;
    loop {
        let path = format!("/containers/{}/json", needed.id);
        let problem = match reached(&engine.get(&path, &[])?["State"], condition) {
            Reached::Yes => return Ok(()),
            Reached::Never(problem) => problem,
            Reached::NotYet if Instant::now() < deadline => {
                thread::sleep(LOOK);
                continue;
            }
            Reached::NotYet => {
                let what = match condition {
                    Condition::Completed => "has not finished",
                    Condition::Started | Condition::Healthy => "is not healthy",
                };
                format!("{what} after {} minutes", patience.as_secs() / 60)
            }
        };
        let name = &needed.name;
        return Err(io::Error::other(format!(
            "not started, because {name} {problem}"
        )));
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Reached {
    Yes,
    NotYet,
    /// It will not by itself, and why.
    Never(String),
}

/// How far a container is, from the `State` Docker gives.
fn reached(state: &Value, condition: Condition) -> Reached {
    let never = |problem: &str| Reached::Never(problem.to_owned());
    let ended = matches!(state["Status"].as_str(), Some("exited" | "dead"));
    let code = state["ExitCode"].as_i64().unwrap_or(0);
    match condition {
        Condition::Started => Reached::Yes,
        Condition::Completed if !ended => Reached::NotYet,
        Condition::Completed if code == 0 => Reached::Yes,
        Condition::Completed => Reached::Never(format!("failed with exit code {code}")),
        Condition::Healthy if ended => Reached::Never(format!("ended with exit code {code}")),
        Condition::Healthy => match state["Health"]["Status"].as_str() {
            None | Some("" | "none") => never("has no health check"),
            Some("healthy") => Reached::Yes,
            Some("unhealthy") => never("is unhealthy"),
            Some(_) => Reached::NotYet,
        },
    }
}

/// Stops a project's containers, first those that need the others.
fn stop_project(engine: &Engine, project: &Project) -> io::Result<()> {
    for step in project.steps().iter().rev() {
        together(step, |one| {
            engine
                .post(
                    &format!("/containers/{}/stop", one.id),
                    &[],
                    Payload::Nothing,
                )
                .map(drop)
        })?;
    }
    Ok(())
}

/// Does `what` to every container at once, and waits for all. The error is
/// the first one's, with its name.
fn together(
    containers: &[&Container],
    what: impl Fn(&Container) -> io::Result<()> + Sync,
) -> io::Result<()> {
    thread::scope(|scope| {
        let what = &what;
        let doing: Vec<_> = containers
            .iter()
            .map(|one| {
                scope.spawn(move || {
                    what(one).map_err(|error| io::Error::other(format!("{}: {error}", one.name)))
                })
            })
            .collect();
        let done: Vec<_> = doing
            .into_iter()
            .map(|one| one.join().expect("only asks Docker"))
            .collect();
        done.into_iter().collect()
    })
}

fn volume_sizes(engine: &Engine) -> io::Result<BTreeMap<String, u64>> {
    let usage = engine.get_within("/system/df", &[("type", "volume")], COUNT)?;
    Ok(array(&usage["Volumes"])
        .iter()
        .filter_map(|volume| {
            // -1 when the engine does not know.
            let size = volume["UsageData"]["Size"].as_i64()?;
            Some((shown(&text(&volume["Name"])), u64::try_from(size).ok()?))
        })
        .collect())
}

fn connect(control: &Path) -> io::Result<Client> {
    Client::connect(control)?.ok_or_else(|| io::Error::other("hideCore is not running"))
}

/// A connection that ends with what follows it.
fn connect_until(control: &Path, following: &Mutex<Following>) -> io::Result<Client> {
    let client = connect(control)?;
    let stopper = client.stopper()?;
    match &mut *following.lock().expect("never poisoned") {
        Following::Open(open) => *open = Some(stopper),
        Following::Closed => return Err(io::ErrorKind::Interrupted.into()),
    }
    Ok(client)
}

/// Something followed until this is dropped.
pub struct Watching {
    _stop: Arc<Mutex<Option<Stopper>>>,
}

/// A container's output, growing.
pub struct Logs {
    shared: Arc<LogsShared>,
}

struct LogsShared {
    lines: Mutex<LogLines>,
    /// The open connections, by container. `None` once nobody reads.
    open: Mutex<Option<BTreeMap<String, Stopper>>>,
}

impl Default for LogsShared {
    fn default() -> Self {
        Self {
            lines: Mutex::default(),
            open: Mutex::new(Some(BTreeMap::new())),
        }
    }
}

impl LogsShared {
    fn lines(&self) -> MutexGuard<'_, LogLines> {
        self.lines.lock().expect("never poisoned")
    }

    /// Keeps the way to end a container's connection. False when nobody
    /// reads any more.
    fn stop(&self, id: &str, stopper: Stopper) -> bool {
        match &mut *self.open.lock().expect("never poisoned") {
            Some(open) => {
                open.insert(id.to_owned(), stopper);
                true
            }
            None => false,
        }
    }
}

/// The last lines of a container, up to ten thousand.
#[derive(Default)]
pub struct LogLines {
    pub lines: VecDeque<Arc<LogLine>>,
    /// How many came before the first one kept.
    pub dropped: usize,
    /// Why they could not be read.
    pub problem: Option<String>,
}

impl LogLines {
    fn add(&mut self, new: Vec<LogLine>) {
        for mut line in new {
            // Docker reads a container's two outputs apart, and several
            // containers come each on its own: only time puts them in order.
            // A line without one goes after what was there.
            line.time = line.time.or(self.lines.back().and_then(|last| last.time));
            let place = self.lines.partition_point(|kept| kept.time <= line.time);
            self.lines.insert(place, Arc::new(line));
        }
        let excess = self.lines.len().saturating_sub(MOST_LINES);
        self.lines.drain(..excess);
        self.dropped += excess;
    }
}

impl Logs {
    /// The lines now. New ones wait while this is held: keep it short.
    pub fn lines(&self) -> MutexGuard<'_, LogLines> {
        self.shared.lines()
    }
}

impl Drop for Logs {
    fn drop(&mut self) {
        *self.shared.open.lock().expect("never poisoned") = None;
    }
}

/// How a copy goes.
#[derive(Debug)]
pub enum Copy {
    Going { files: u64, bytes: u64 },
    Ended(io::Result<Copied>),
}

/// How the making of a machine goes.
#[derive(Debug)]
pub enum Make {
    Going(MachineProgress),
    /// It is made, and starts.
    Starting,
    Ended(io::Result<()>),
}

/// A machine being made. Dropping it gives it up.
pub struct Making {
    _stop: Copying,
}

/// How giving space back goes.
#[derive(Debug)]
pub enum Compaction {
    Going(MachineProgress),
    Ended(io::Result<Compacted>),
}

/// How turning Kubernetes on goes.
#[derive(Debug)]
pub enum TurnOn {
    Going(MachineProgress),
    Ended(io::Result<()>),
}

/// Kubernetes being turned on: see [`Live::turn_on_kubernetes`].
pub struct TurningOn {
    _stop: Copying,
}

/// Space being given back: see [`Live::compact`].
pub struct Compacting {
    _stop: Copying,
}

/// A copy being saved, given up when this is dropped.
pub struct Copying {
    following: Arc<Mutex<Following>>,
}

impl Drop for Copying {
    fn drop(&mut self) {
        *self.following.lock().expect("never poisoned") = Following::Closed;
    }
}

/// The steps of a build that is followed.
pub struct Building {
    shared: Arc<BuildingShared>,
}

#[derive(Default)]
struct BuildingShared {
    progress: Mutex<Progress>,
    following: Mutex<Following>,
}

/// What ends the call, once there is one, and that nobody wants it any more.
enum Following {
    Open(Option<Stopper>),
    Closed,
}

impl Default for Following {
    fn default() -> Self {
        Self::Open(None)
    }
}

impl BuildingShared {
    fn following(&self) -> MutexGuard<'_, Following> {
        self.following.lock().expect("never poisoned")
    }

    fn progress(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().expect("never poisoned")
    }
}

impl Building {
    pub fn progress(&self) -> MutexGuard<'_, Progress> {
        self.shared.progress()
    }
}

impl Drop for Building {
    fn drop(&mut self) {
        *self.shared.following() = Following::Closed;
    }
}

#[cfg(test)]
mod tests {
    use hidecore_core::volumes::{OfVolume, VolumeSnapshot};

    use super::*;

    #[test]
    fn a_list_has_an_end_and_says_so() {
        let (mut current, mut all) = (Arc::new(Vec::new()), None);
        let mut put = |count: usize| {
            let changed = replace(&mut current, &mut all, Some((0..count).collect()));
            (changed, current.len(), all)
        };
        assert_eq!(put(MOST_ITEMS), (true, MOST_ITEMS, None));
        let more = MOST_ITEMS + 5;
        assert_eq!(put(more), (true, MOST_ITEMS, Some(more)));
        assert_eq!(put(more), (false, MOST_ITEMS, Some(more)));
        assert_eq!(put(3), (true, 3, None));
    }

    #[test]
    fn a_service_waits_for_what_its_file_says() {
        use Condition::{Completed, Healthy, Started};
        let state = |status: &str, code: i64, health: &str| json!({ "Status": status, "ExitCode": code, "Health": { "Status": health } });
        let never = |problem: &str| Reached::Never(problem.to_owned());
        let running = json!({ "Status": "running", "ExitCode": 0 });
        assert_eq!(reached(&running, Started), Reached::Yes);
        assert_eq!(reached(&running, Completed), Reached::NotYet);
        assert_eq!(reached(&running, Healthy), never("has no health check"));

        let health = |health: &str| reached(&state("running", 0, health), Healthy);
        assert_eq!(health("starting"), Reached::NotYet);
        assert_eq!(health("healthy"), Reached::Yes);
        assert_eq!(health("unhealthy"), never("is unhealthy"));
        // What it was before it ended says nothing.
        assert_eq!(
            reached(&state("exited", 137, "healthy"), Healthy),
            never("ended with exit code 137")
        );
        assert_eq!(reached(&state("exited", 0, ""), Completed), Reached::Yes);
        assert_eq!(
            reached(&state("exited", 1, ""), Completed),
            never("failed with exit code 1")
        );
    }

    #[test]
    fn events_touch_lists() {
        let event = |kind: &str, action: &str| {
            let actor = json!({ "ID": "a", "Attributes": { "container": "b" } });
            touched(&json!({ "Type": kind, "Action": action, "Actor": actor }))
        };
        let one = |id: &str| Touched::Container(id.to_owned());
        assert_eq!(event("container", "start"), [one("a")]);
        assert_eq!(event("container", "health_status: healthy"), [one("a")]);
        assert_eq!(event("container", "destroy"), [Touched::Gone("a".into())]);
        assert_eq!(event("container", "exec_start: /bin/sh -c true"), []);
        assert_eq!(event("network", "create"), [Touched::List(Kind::Network)]);
        assert_eq!(
            event("network", "connect"),
            [one("b"), Touched::List(Kind::Network)]
        );
        assert_eq!(event("network", "destroy"), [Touched::List(Kind::Network)]);
        assert_eq!(event("builder", "prune"), []);
        // Of one that does not say which, all are read.
        let nobody = json!({ "Type": "container", "Action": "start" });
        assert_eq!(touched(&nobody), [Touched::List(Kind::Container)]);
    }

    fn container(id: &str, name: &str, state: &str) -> Container {
        Container::read(&json!({ "Id": id, "Names": [format!("/{name}")], "State": state }))
    }

    #[test]
    fn only_the_containers_that_changed_are_read() {
        let one = |id: &str| Touched::Container(id.to_owned());
        let mut stale = Stale::all();
        assert!(!stale.is_few());
        stale.read();
        assert_eq!(stale.lists, [Kind::Container].into());
        stale.settled();
        assert!(stale.is_empty() && !stale.is_few());

        // What happened to one that is gone does not matter.
        for touched in [one("b"), one("c"), one("d"), Touched::Gone("c".into())] {
            stale.add(touched);
        }
        assert!(stale.is_few());
        let before = ["a", "b", "c"].map(|id| container(id, id, "running"));
        let new = vec![
            container("d", "aa", "created"),
            container("b", "z", "exited"),
            // Of an engine that tells of all, whatever it is asked.
            container("a", "a", "exited"),
        ];
        assert_eq!(
            stale.put(&before, new),
            [
                container("a", "a", "running"),
                container("d", "aa", "created"),
                container("b", "z", "exited"),
            ]
        );
        // They are read once more, and the one that is gone is not.
        stale.read();
        assert_eq!(stale.containers, ["b".into(), "d".into()].into());
        assert!(stale.gone.is_empty() && stale.is_few());
        stale.settled();
        // All that is left of many is that they are gone.
        for id in 0..1000 {
            stale.add(Touched::Gone(id.to_string()));
        }
        assert!(stale.is_few());
    }

    #[test]
    fn all_containers_are_read_where_that_is_right() {
        let one = |id: usize| Touched::Container(id.to_string());
        let mut stale = Stale::default();
        (0..=Stale::FEW).for_each(|id| stale.add(one(id)));
        assert!(!stale.is_few() && stale.lists.contains(&Kind::Container));

        // An image may have lost its name to another: known with the next container.
        let mut stale = Stale::default();
        stale.add(Touched::List(Kind::Image));
        assert_eq!(stale.lists, [Kind::Image].into());
        stale.read();
        stale.settled();
        stale.add(one(1));
        assert!(!stale.is_few());
        stale.read();
        stale.settled();
        stale.add(one(1));
        assert!(stale.is_few());
    }

    #[test]
    fn what_was_deleted_shows_no_more() {
        let image = |id: &str, tags: &[&str]| Image::read(&json!({ "Id": id, "RepoTags": tags }));
        let mut now = Snapshot {
            containers: Arc::new(vec![container("a", "web", "running")]),
            images: Arc::new(vec![image("i", &["x:1", "x:2"]), image("j", &[])]),
            ..Snapshot::default()
        };
        let mut deleted = |action: Action| {
            let changed = forget(&mut now, &action);
            (changed, now.containers.len(), now.images.len())
        };
        assert_eq!(deleted(Action::StopContainer("a".into())), (false, 1, 2));
        assert_eq!(deleted(Action::RemoveContainer("b".into())), (false, 1, 2));
        assert_eq!(deleted(Action::RemoveContainer("a".into())), (true, 0, 2));
        // It has another name still.
        let names = |names: &[&str]| Action::RemoveImage(names.iter().map(|&n| n.into()).collect());
        assert_eq!(deleted(names(&["x:1"])), (false, 0, 2));
        assert_eq!(deleted(names(&["x:1", "x:2"])), (true, 0, 1));
        assert_eq!(deleted(names(&["j"])), (true, 0, 0));
    }

    #[test]
    fn a_volume_goes_with_its_snapshots_or_without() {
        let kept = |name: &str| VolumeSnapshot {
            snapshot: hidecore_core::machine::Snapshot {
                name: name.into(),
                at: 0,
                size: 1,
            },
            of: OfVolume::default(),
        };
        let volume = |name: &str| Volume {
            name: name.into(),
            driver: "local".into(),
            created: String::new(),
            labels: Default::default(),
            is_elsewhere: false,
        };
        let of = |volume: &str, snapshots: &[&str]| KeptVolume {
            volume: volume.into(),
            is_there: true,
            snapshots: snapshots.iter().map(|name| kept(name)).collect(),
        };
        let mut now = Snapshot {
            volumes: Arc::new(vec![volume("a"), volume("b")]),
            kept_volumes: Arc::new(vec![of("a", &["1", "2"]), of("b", &["1", "2"])]),
            ..Snapshot::default()
        };
        let mut deleted = |action: Action| {
            let changed = forget(&mut now, &action);
            let kept = now.kept_volumes.iter();
            let kept: usize = kept.map(|one| one.snapshots.len()).sum();
            (changed, now.volumes.len(), kept)
        };
        let forget = |volume: &str, all: &[&str]| {
            let all = all.iter().map(|&name| name.into()).collect();
            Action::ForgetVolumeSnapshots(volume.into(), all)
        };
        assert_eq!(deleted(Action::RemoveVolume("a".into())), (true, 1, 4));
        assert_eq!(deleted(forget("a", &["1"])), (true, 1, 3));
        assert_eq!(deleted(forget("c", &["1"])), (false, 1, 3));
        let both = Action::RemoveVolumeAndSnapshots("b".into(), vec!["1".into(), "2".into()]);
        assert_eq!(deleted(both), (true, 0, 1));
        assert_eq!(deleted(forget("a", &["2"])), (true, 0, 0));
        assert_eq!(now.kept_volumes.len(), 0, "nothing is left of their names");
    }

    #[test]
    fn both_outputs_in_the_order_of_time() {
        let line = |nanos| LogLine {
            text: String::new(),
            time: Some(Time { secs: 5, nanos }),
            is_error: false,
            source: "".into(),
        };
        let mut lines = LogLines::default();
        lines.add([1, 4, 2, 3, 5, 5].map(line).into());
        let order: Vec<_> = lines
            .lines
            .iter()
            .map(|line| line.time.unwrap().nanos)
            .collect();
        assert_eq!(order, [1, 2, 3, 4, 5, 5]);
    }

    #[test]
    fn only_the_last_lines_are_kept() {
        let line = |number: usize| LogLine {
            text: number.to_string(),
            time: None,
            is_error: false,
            source: "".into(),
        };
        let mut lines = LogLines::default();
        lines.add((0..MOST_LINES).map(line).collect());
        lines.add((0..3).map(line).collect());
        assert_eq!((lines.lines.len(), lines.dropped), (MOST_LINES, 3));
        assert_eq!(lines.lines[0].text, "3");
    }
}
