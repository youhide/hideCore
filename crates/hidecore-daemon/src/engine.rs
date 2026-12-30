//! The engine host's life: started when something needs it, stopped on
//! request or when nothing uses it, paused when only idle containers do
//! (ADR 0010: memory comes back by stopping).
//!
//! The engine does not know how a machine is made: a [`Backend`] does
//! (Virtualization.framework on macOS). Everything here is the same on every
//! platform.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use hidecore_core::config::{FreezePolicy, IdleConfig};
use hidecore_core::costs::Costs;
use hidecore_core::desktop::{NoWindows, Windows};
use hidecore_core::disk::STAYS;
use hidecore_core::domains::{self, Route, Site};
use hidecore_core::guest::{AGENT_PORT, AgentMessage, HostMessage};
use hidecore_core::kubernetes::Kubernetes;
use hidecore_core::kvm::Lacks;
use hidecore_core::machine;
use hidecore_core::model::{
    Certificates, EngineState, Environment, EnvironmentKind, Fell, Https, LostPort, Status, VmUsage,
};
use hidecore_core::room::RoomLeft;
use hidecore_core::usb::Usb;
use hidecore_platform::ipc::{self, BlockingStream, Stream};
use tokio::sync::{Mutex, RwLock, watch};

use crate::agent::Agent;
use crate::commands::Commands;
use crate::compact;
use crate::computers::Computers;
use crate::files::Mounts;
use crate::host::HOST;
use crate::os::path_here;
use crate::trust::{self, Added, Found};

/// What a start waits for, in words for the user.
pub type Waits = watch::Sender<Option<String>>;

/// Makes machines. Each boot gets a new one.
pub trait Backend: Send + Sync + 'static {
    type Machine: Machine;

    /// Creates and starts a machine; returns once it runs. Blocking. Whoever waits for it finds
    /// in `waits` what that takes long for. It is given up soon after `ends` is set.
    fn boot(&self, waits: &Waits, ends: &AtomicBool) -> io::Result<Self::Machine>;

    /// Leaves its place as it was. Nothing runs in it any more, nor will.
    fn leave(&self) -> io::Result<()> {
        Ok(())
    }

    /// The disk that gives space back only when it is asked to. `None` where there is none.
    fn disk(&self) -> Option<&dyn compact::Disk> {
        None
    }

    /// The controllers of cgroups that it has to do without.
    fn lacking(&self) -> Vec<String> {
        Vec::new()
    }

    /// The most files that its programs may have open, where this computer says it.
    fn most_files(&self) -> Option<u64> {
        None
    }

    /// Whether it stands still while this computer's disk is full: what is written in it would
    /// be lost otherwise. Not where who writes hears of it, as any program here does.
    fn waits_for_room(&self) -> bool {
        false
    }

    /// Whether this computer has a `/dev/kvm` that refuses containers now.
    fn kvm_refuses(&self) -> bool {
        false
    }

    /// Why Linux machines cannot run virtual machines here now, if that is known.
    fn lacks_kvm(&self) -> Option<Lacks> {
        None
    }
}

/// A running machine. Every call blocks.
pub trait Machine: Send + Sync + 'static {
    /// Opens a vsock connection to `port` in the guest.
    fn connect(&self, port: u32) -> io::Result<BlockingStream>;
    /// Whether it still runs: the guest may have powered itself off.
    fn running(&self) -> bool;
    /// Why its system goes no further, if it said so. It may count as running all the same.
    fn broke(&self) -> Option<String> {
        None
    }
    /// Stops it at once, as pulling the plug.
    fn kill(&self) -> io::Result<()>;
    /// Freezes it: no CPU, its memory kept.
    fn pause(&self) -> io::Result<()>;
    fn resume(&self) -> io::Result<()>;
    /// Told how much is `free` on this computer's disk, for what it still has to write there. Returns
    /// how much of that is not to be used up before it is told again.
    fn mind_room(&self, _free: u64) -> io::Result<u64> {
        Ok(0)
    }
    /// What it uses of the host. `None` when that cannot be told.
    fn usage(&self) -> Option<VmUsage>;
}

/// The services of Kubernetes that have names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Services {
    pub sites: Vec<Site>,
    /// The cluster said so since it was turned on.
    pub known: bool,
    /// It is on, and they are there. Not so while it starts again: those of before come back.
    pub now: bool,
}

fn programs(windows: &Option<Windows>) -> u32 {
    windows.as_ref().map_or(0, |windows| windows.programs)
}

/// Whether what changed in the machines is somebody's use of them.
fn is_use(before: &[machine::Machine], now: &[machine::Machine]) -> bool {
    before.len() != now.len()
        || before.iter().zip(now).any(|(before, now)| {
            let same = (&before.name, before.running, before.shells)
                == (&now.name, now.running, now.shells);
            !same && (now.running || now.rest != machine::Rest::Asleep)
        })
}

/// How long the agent has to answer after the machine starts.
const AGENT_TIMEOUT: Duration = Duration::from_secs(30);
/// For what the VM's memory goes to, which takes the agent milliseconds.
const COSTS_TIMEOUT: Duration = Duration::from_secs(2);
/// How long finding the computer's certificates may take. Less than Docker waits for them.
const TRUST_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the guest has to power off before it is killed: Docker's own
/// 15 s for its containers to stop, and some room. Shorter than the 30 s
/// launchd waits for the daemon to exit (the agent's `ExitTimeOut`).
const POWER_OFF_TIMEOUT: Duration = Duration::from_secs(20);

pub struct Engine<B: Backend> {
    backend: B,
    machine: Mutex<Option<Arc<B::Machine>>>,
    state: watch::Sender<EngineState>,
    /// The daemon ends: what comes now starts nothing any more.
    ends: AtomicBool,
    /// Why nothing starts it now, for whoever wants it.
    aside: watch::Sender<Option<&'static str>>,
    waits: Waits,
    /// Why it does not run though nobody stopped it.
    fell: watch::Sender<Option<Fell>>,
    /// Held while its disk gives space back.
    pub(crate) compacting: Mutex<()>,
    /// Says what Docker has. Without it, the disk gives nothing back.
    pub kept: OnceLock<compact::Look>,
    /// Connections in flight, for idle detection.
    pub(crate) active: AtomicUsize,
    /// When something last used the engine: a connection opened or closed,
    /// a container started or stopped, a boot.
    used: std::sync::Mutex<Instant>,
    /// Containers running in the guest, as its feed last said.
    containers: AtomicU32,
    /// Whether something runs in the engine, or did when it was told to stop.
    busy: watch::Sender<bool>,
    /// How many of [`Self::keep_busy`]'s guards there are.
    off_for_now: AtomicUsize,
    /// The host folders and files those containers mount (ADR 0015).
    mounts: watch::Sender<Mounts>,
    /// The Linux machines, as the feed last said (ADR 0023).
    machines: watch::Sender<Vec<machine::Machine>>,
    /// The containers' ports that could not be opened here.
    lost_ports: watch::Sender<Vec<LostPort>>,
    no_windows: watch::Sender<Option<NoWindows>>,
    /// Why some machines may be missing, as the guest last said.
    machines_trouble: watch::Sender<Option<String>>,
    /// What the guest's own compositor says, as the feed last did. `None` without a guest.
    windows: watch::Sender<Option<Windows>>,
    room: watch::Sender<RoomLeft>,
    /// It is frozen for want of room, and not because nothing used it.
    held: AtomicBool,
    /// The containers that run, for the names they have.
    sites: std::sync::Mutex<Vec<Site>>,
    /// What has a name in the cluster.
    services: watch::Sender<Services>,
    /// Held to write while a machine is put to sleep, and to read while a
    /// session begins in one.
    pub(crate) sleep: RwLock<()>,
    /// The port the names of containers are on (ADR 0021).
    pub domains: OnceLock<u16>,
    /// The same over HTTPS, if it was asked for (ADR 0027).
    pub https: OnceLock<Https>,
    /// Finds the certificates that the engine is to trust besides its own (ADR 0032).
    /// Without it, none.
    pub trust: OnceLock<trust::Look>,
    /// Those that it was given when it last started.
    trusted: std::sync::Mutex<Found>,
    /// The text of `config.toml` the daemon started with, or that it changed itself since.
    pub config: std::sync::Mutex<Option<String>>,
    /// Kubernetes, on this computer and in the engine (ADR 0038).
    kubernetes: watch::Sender<Kubernetes>,
    /// What is plugged into this computer, for Linux (ADR 0046).
    usb: watch::Sender<Usb>,
    /// Which machines may run commands here. Without it, none.
    pub commands: OnceLock<Commands>,
    /// The whole computers (ADR 0042), where there can be any.
    pub computers: OnceLock<Arc<Computers>>,
}

impl<B: Backend> Engine<B> {
    pub fn new(backend: B) -> Arc<Self> {
        Arc::new(Self {
            backend,
            machine: Mutex::new(None),
            state: watch::Sender::new(EngineState::Stopped),
            ends: AtomicBool::new(false),
            aside: watch::Sender::new(None),
            waits: watch::Sender::new(None),
            fell: watch::Sender::new(None),
            compacting: Mutex::default(),
            kept: OnceLock::new(),
            active: AtomicUsize::new(0),
            used: std::sync::Mutex::new(Instant::now()),
            containers: AtomicU32::new(0),
            busy: watch::Sender::new(false),
            off_for_now: AtomicUsize::new(0),
            mounts: watch::Sender::new(Mounts::default()),
            machines: watch::Sender::new(Vec::new()),
            lost_ports: watch::Sender::new(Vec::new()),
            no_windows: watch::Sender::default(),
            machines_trouble: watch::Sender::default(),
            windows: watch::Sender::new(None),
            room: watch::Sender::default(),
            held: AtomicBool::new(false),
            sites: Default::default(),
            services: watch::Sender::default(),
            sleep: RwLock::default(),
            domains: OnceLock::new(),
            https: OnceLock::new(),
            trust: OnceLock::new(),
            trusted: Default::default(),
            config: Default::default(),
            kubernetes: watch::Sender::default(),
            usb: watch::Sender::default(),
            commands: OnceLock::new(),
            computers: OnceLock::new(),
        })
    }

    /// For the end of the daemon, once the engine has stopped.
    pub fn leave(&self) {
        if let Err(error) = self.backend.leave() {
            log!("leaving: {error}");
        }
    }

    pub fn status(&self) -> Status {
        let state = *self.state.borrow();
        Status {
            state,
            environments: [Environment {
                name: "docker".into(),
                kind: EnvironmentKind::Docker,
                // Frozen, it is as it was: the state says that it stands still.
                running: matches!(state, EngineState::Running | EngineState::Frozen),
            }]
            .into_iter()
            .chain(self.machines.borrow().iter().map(|machine| Environment {
                name: machine.name.clone(),
                kind: EnvironmentKind::Machine {
                    distro: machine.distro.clone(),
                },
                running: machine.running,
            }))
            .collect(),
            machines: self.machines.borrow().clone(),
            computers: self
                .computers
                .get()
                .map(|computers| computers.all().borrow().clone())
                .unwrap_or_default(),
            domains: self.domains.get().copied(),
            https: self.https.get().cloned(),
            lost_ports: self.lost_ports.borrow().clone(),
            certificates: None,
            lacking: self.backend.lacking(),
            most_files: self.backend.most_files(),
            kvm_refuses: self.backend.kvm_refuses(),
            lacks_kvm: self.backend.lacks_kvm(),
            compacting: self.aside.borrow().is_some(),
            waits: self.waits.borrow().clone(),
            fell: self.fell.borrow().clone(),
            no_windows: self.no_windows.borrow().clone(),
            machines_trouble: self.machines_trouble.borrow().clone(),
            room: *self.room.borrow(),
            config: self.config.lock().expect("never poisoned").clone(),
            vm: None,
            kubernetes: self.kubernetes.borrow().clone(),
            usb: self.usb.borrow().clone(),
        }
    }

    /// Fails if a Linux machine is to have virtual machines and cannot. One that has them
    /// already may keep the choice, so that others can be made.
    pub fn may_choose(&self, name: &str, choices: &machine::Choices) -> io::Result<()> {
        if !choices.virtual_machines {
            return Ok(());
        }
        let machines = self.machines.borrow();
        let before = machines.iter().find(|machine| machine.name == name);
        if before.is_some_and(|machine| machine.choices.virtual_machines) {
            return Ok(());
        }
        let Some(lacks) = self.backend.lacks_kvm() else {
            return Ok(());
        };
        let words = [&[lacks.why()], lacks.commands()].concat();
        Err(io::Error::other(words.join("\n")))
    }

    /// The status with what the VM uses, which takes a moment to find out.
    pub async fn full_status(&self) -> Status {
        // Held while the machine starts or stops: nothing to tell then.
        let vm = self.usage().await;
        Status {
            vm,
            certificates: self.certificates().await,
            ..self.status()
        }
    }

    /// The computer's certificates that the engine has, or that it would start with.
    async fn certificates(&self) -> Option<Certificates> {
        let now = self.look_for_certificates().await?;
        let up = matches!(
            *self.state.borrow(),
            EngineState::Running | EngineState::Frozen
        );
        let given = self.trusted.lock().expect("never poisoned").clone();
        let changed = up && given != now;
        let has = if up { given } else { now };
        Some(Certificates {
            registries: has.registries(),
            names: has.added.into_iter().map(|added| added.name).collect(),
            changed,
        })
    }

    /// `None` where the engine is not to have any. What cannot be found out is none:
    /// Docker is not to wait for it.
    async fn look_for_certificates(&self) -> Option<Found> {
        let look = self.trust.get()?.clone();
        let found = tokio::time::timeout(TRUST_TIMEOUT, blocking(move || look())).await;
        let found = found.unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()));
        Some(found.unwrap_or_else(|error| {
            log!("this computer's certificates: {error}");
            Found::default()
        }))
    }

    /// Gives the engine the certificates that Docker waits for.
    async fn give_certificates(&self, agent: &mut Agent, found: Option<Found>) {
        let Some(found) = found else { return };
        let message = HostMessage::Trust {
            certificates: found.added.iter().map(Added::pem).collect(),
            registries: found.files.clone(),
        };
        // Not through `ask`, whose errors repeat the message.
        let answer = async {
            agent.send(&message).await?;
            match agent.next().await? {
                AgentMessage::Error { message } => Err(io::Error::other(message)),
                _ => Ok(()),
            }
        };
        let given = match answer.await {
            Ok(()) => found,
            Err(error) => {
                log!("the engine and this computer's certificates: {error}");
                Found::default()
            }
        };
        if given != Found::default() {
            log!(
                "the engine has {} of this computer's certificates, and those of {} registries",
                given.added.len(),
                given.registries().len()
            );
        }
        *self.trusted.lock().expect("never poisoned") = given;
    }

    async fn usage(&self) -> Option<VmUsage> {
        let machine = self.machine.try_lock().ok()?.clone()?;
        blocking(move || Ok(machine.usage())).await.ok().flatten()
    }

    /// What the VM costs, and what is in it. Looking is no use of it: it neither
    /// wakes it nor keeps it from sleeping.
    pub async fn costs(&self) -> Costs {
        let inside = async {
            if *self.state.borrow() != EngineState::Running {
                return None;
            }
            let machine = self.machine.try_lock().ok()?.clone()?;
            let mut agent = Agent::greet(connect(&machine, AGENT_PORT).await.ok()?)
                .await
                .ok()?;
            match agent.ask(&HostMessage::Costs).await.ok()? {
                AgentMessage::Costs(inside) => Some(inside),
                _ => None,
            }
        };
        // The VM may be paused before it answers.
        let inside = tokio::time::timeout(COSTS_TIMEOUT, inside).await;
        Costs {
            inside: inside.ok().flatten(),
            vm: self.usage().await,
        }
    }

    /// The running machine, started if it is not.
    pub async fn machine(&self) -> io::Result<Arc<B::Machine>> {
        let mut slot = self.machine.lock().await;
        if let Some(machine) = self.live(&mut slot).await? {
            if *self.state.borrow() == EngineState::Frozen {
                self.resume(&machine).await?;
            }
            return Ok(machine);
        }
        if self.ends.load(Ordering::SeqCst) {
            return Err(io::Error::other("hideCore is stopping"));
        }
        if let Some(why) = *self.aside.borrow() {
            return Err(io::Error::other(why));
        }
        self.state.send_replace(EngineState::Starting);
        let begin = Instant::now();
        let booted = self.boot().await;
        match booted {
            Ok(machine) => {
                log!(
                    "the {HOST} answers, {} ms after start",
                    begin.elapsed().as_millis()
                );
                // The guest booted on its hardware clock, whole seconds.
                if let Err(error) = set_clock(&machine).await {
                    log!("the guest's clock: {error}");
                }
                // Before the state, which is what is followed.
                self.fell.send_replace(None);
                self.state.send_replace(EngineState::Running);
                self.forget_containers();
                self.touch();
                *slot = Some(machine.clone());
                Ok(machine)
            }
            Err(error) => {
                self.has_fallen(Fell::DidNotStart(error.to_string()));
                self.state.send_replace(EngineState::Stopped);
                Err(error)
            }
        }
    }

    /// The machine in `slot`, if it still runs, frozen or not. One that ended without being
    /// asked to, as WSL's `--shutdown` ends it, has stopped like any other: nothing waits for
    /// it any more, and the next use starts it again.
    async fn live(
        &self,
        slot: &mut Option<Arc<B::Machine>>,
    ) -> io::Result<Option<Arc<B::Machine>>> {
        let Some(machine) = slot.clone() else {
            return Ok(None);
        };
        let runs = blocking({
            let machine = machine.clone();
            move || Ok(machine.running())
        });
        if runs.await? {
            return Ok(Some(machine));
        }
        log!("the {HOST} stopped on its own");
        *slot = None;
        self.has_fallen(Fell::Ended);
        self.state.send_replace(EngineState::Stopped);
        self.forget_containers();
        Ok(None)
    }

    /// For the user to hear of, unless hideCore is about to end anyway.
    fn has_fallen(&self, how: Fell) {
        if !self.ends.load(Ordering::SeqCst) {
            self.fell.send_replace(Some(how));
        }
    }

    async fn boot(&self) -> io::Result<Arc<B::Machine>> {
        // Together, so that nobody waits for the certificates.
        let (machine, certificates) =
            tokio::join!(self.boot_machine(), self.look_for_certificates());
        let (machine, mut agent) = machine?;
        self.give_certificates(&mut agent, certificates).await;
        Ok(machine)
    }

    async fn boot_machine(&self) -> io::Result<(Arc<B::Machine>, Agent)> {
        // The backend is borrowed, not moved: boot it on this task's thread
        // through block_in_place, which the multi-threaded runtime allows.
        let booted = tokio::task::block_in_place(|| self.backend.boot(&self.waits, &self.ends));
        self.waits.send_replace(None);
        let machine = Arc::new(booted?);
        let mut last = None;
        let greeted = tokio::select! {
            greeted = greet(&machine, &mut last) => greeted,
            why = self.gives_up(&machine) => Err(why),
        };
        match greeted {
            Ok(agent) => Ok((machine, agent)),
            Err(error) => {
                let _ = blocking(move || machine.kill()).await;
                let error = match last {
                    Some(last) if error.kind() == io::ErrorKind::TimedOut => {
                        io::Error::other(format!("{error}: {last}"))
                    }
                    _ => error,
                };
                Err(error)
            }
        }
    }

    /// Why nobody waits any longer for the agent of a machine that starts. A guest that broke
    /// answers nothing, not even that it cannot be connected to.
    async fn gives_up(&self, machine: &Arc<B::Machine>) -> io::Error {
        let deadline = Instant::now() + AGENT_TIMEOUT;
        while Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if self.ends.load(Ordering::SeqCst) {
                return stopping();
            }
            let machine = machine.clone();
            if let Ok(Some(why)) = blocking(move || Ok(machine.broke())).await {
                return io::Error::other(why);
            }
        }
        io::Error::new(
            io::ErrorKind::TimedOut,
            "the guest's agent did not answer in time",
        )
    }

    /// Follows the engine's state.
    pub fn state(&self) -> watch::Receiver<EngineState> {
        self.state.subscribe()
    }

    /// A connection to `port` in the guest if the machine runs, without
    /// starting or resuming it, nor waiting while it starts or stops: for
    /// what only matters while it runs.
    pub async fn connect_running(&self, port: u32) -> io::Result<Option<Stream>> {
        if *self.state.borrow() != EngineState::Running {
            return Ok(None);
        }
        // Held until connected, so that it does not freeze meanwhile.
        let mut slot = self.machine.lock().await;
        match self.live(&mut slot).await? {
            Some(machine) if *self.state.borrow() == EngineState::Running => {
                connect(&machine, port).await.map(Some)
            }
            _ => Ok(None),
        }
    }

    /// A connection to `port` in the guest if the machine is up, resuming it
    /// if it is frozen, but never starting it.
    pub async fn connect_up(&self, port: u32) -> io::Result<Option<Stream>> {
        let machine = {
            let mut slot = self.machine.lock().await;
            let Some(machine) = self.live(&mut slot).await? else {
                return Ok(None);
            };
            if *self.state.borrow() == EngineState::Frozen {
                self.resume(&machine).await?;
            }
            machine
        };
        connect(&machine, port).await.map(Some)
    }

    /// A connection to `port` in the guest, starting the machine if needed.
    pub async fn connect(&self, port: u32) -> io::Result<Stream> {
        let machine = self.machine().await?;
        connect(&machine, port).await
    }

    /// Counts a connection as activity until the guard is dropped.
    pub fn activity(self: &Arc<Self>) -> Activity<B> {
        self.active.fetch_add(1, Ordering::SeqCst);
        self.touch();
        Activity {
            engine: self.clone(),
        }
    }

    /// What the guest's feed says runs: a change counts as use.
    pub fn note_containers(&self, running: u32, mounts: Mounts) {
        if self.containers.swap(running, Ordering::SeqCst) != running {
            self.touch();
        }
        self.mounts.send_if_modified(|current| {
            let changed = *current != mounts;
            *current = mounts;
            changed
        });
    }

    /// The same, as Kubernetes stands still: nobody used it for long enough, and the engine need
    /// not wait as long again.
    pub fn note_still_pods(&self, running: u32) {
        self.containers.store(running, Ordering::SeqCst);
    }

    /// The machines the guest has: one that starts or stops counts as use, and
    /// so does a shell in one. One that goes to sleep does not: it was not used
    /// for long enough, and the VM need not wait as long again.
    pub fn note_machines(&self, mut machines: Vec<machine::Machine>) {
        // Not as the guest says.
        for machine in &mut machines {
            machine.commands = self
                .commands
                .get()
                .is_some_and(|commands| commands.allows(&machine.name));
            // By their names here.
            for share in machine.choices.shares.iter_mut().flatten() {
                share.path = path_here(&share.path);
            }
        }
        let mut used = false;
        self.machines.send_if_modified(|current| {
            let changed = *current != machines;
            used = changed && is_use(current, &machines);
            *current = machines;
            changed
        });
        if used {
            self.touch();
        }
    }

    /// Whether the programs in a machine may run commands here, as the user says.
    pub fn allow_commands(&self, name: &str, on: bool) -> io::Result<()> {
        let Some(commands) = self.commands.get() else {
            // Nobody may anyway.
            return if on {
                Err(io::ErrorKind::Unsupported.into())
            } else {
                Ok(())
            };
        };
        let machines = self.machines.borrow().clone();
        if on && !machines.iter().any(|machine| machine.name == name) {
            return Err(io::Error::other(format!("no machine called {name}")));
        }
        let allowed = commands.allow(name, on);
        self.note_machines(machines);
        allowed
    }

    /// Takes the guest's word for which machines there are: what was allowed to
    /// one that is gone is not for the next of its name.
    pub fn only_machines(&self, machines: &[machine::Machine]) {
        if let Some(commands) = self.commands.get()
            && let Err(error) = commands.keep_only(machines)
        {
            log!("commands of machines: {error}");
        }
    }

    pub fn note_sites(&self, sites: Vec<Site>) {
        *self.sites.lock().expect("never poisoned") = sites;
    }

    pub fn note_services(&self, change: impl FnOnce(&mut Services)) {
        self.services.send_if_modified(|services| {
            let before = services.clone();
            change(services);
            *services != before
        });
    }

    /// Follows them.
    pub fn services(&self) -> watch::Receiver<Services> {
        self.services.subscribe()
    }

    /// Whether a container or a project has a name under `hidecore.localhost`
    /// that a new machine would have.
    pub fn has_name(&self, name: &str) -> bool {
        let sites = self.sites.lock().expect("never poisoned");
        self.domains.get().is_some() && domains::route(&sites, name) != Route::Nobody
    }

    /// Follows them.
    pub fn machines(&self) -> watch::Receiver<Vec<machine::Machine>> {
        self.machines.subscribe()
    }

    pub fn note_kubernetes(&self, change: impl FnOnce(&mut Kubernetes)) {
        self.kubernetes.send_if_modified(|kubernetes| {
            let before = kubernetes.clone();
            change(kubernetes);
            *kubernetes != before
        });
    }

    /// Follows it.
    pub fn kubernetes(&self) -> watch::Receiver<Kubernetes> {
        self.kubernetes.subscribe()
    }

    pub fn note_usb(&self, change: impl FnOnce(&mut Usb)) {
        self.usb.send_if_modified(|usb| {
            let before = usb.clone();
            change(usb);
            *usb != before
        });
    }

    /// Follows it.
    pub fn usb(&self) -> watch::Receiver<Usb> {
        self.usb.subscribe()
    }

    /// The daemon changed `config.toml` and does as it says already. If there was something
    /// in it before that waits for a new start, that still does.
    pub fn config_is_now(&self, before: &str, now: String) {
        let mut config = self.config.lock().expect("never poisoned");
        if config.as_deref() == Some(before) {
            *config = Some(now);
        }
    }

    pub fn note_lost_ports(&self, lost: Vec<LostPort>) {
        self.lost_ports.send_if_modified(|current| {
            let changed = *current != lost;
            *current = lost;
            changed
        });
    }

    /// Follows them.
    pub fn lost_ports(&self) -> watch::Receiver<Vec<LostPort>> {
        self.lost_ports.subscribe()
    }

    /// Notes why Linux programs cannot open windows here, if they cannot.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn note_no_windows(&self, why: Option<NoWindows>) {
        self.no_windows.send_if_modified(|current| {
            let new = *current != why;
            *current = why;
            new
        });
    }

    pub fn no_windows(&self) -> watch::Receiver<Option<NoWindows>> {
        self.no_windows.subscribe()
    }

    /// Notes why some machines may be missing, if they may.
    pub fn note_machines_trouble(&self, why: Option<String>) {
        self.machines_trouble.send_if_modified(|current| {
            let new = *current != why;
            *current = why;
            new
        });
    }

    pub fn machines_trouble(&self) -> watch::Receiver<Option<String>> {
        self.machines_trouble.subscribe()
    }

    /// The programs that have windows through the guest's own compositor (ADR 0040, 5). While
    /// there is one, the engine is in use.
    pub fn note_windows(&self, windows: Option<Windows>) {
        let mut used = false;
        self.windows.send_if_modified(|current| {
            used = programs(current) != programs(&windows);
            let changed = *current != windows;
            *current = windows;
            changed
        });
        if used {
            self.touch();
        }
    }

    /// Follows them.
    #[cfg(target_os = "macos")]
    pub fn windows(&self) -> watch::Receiver<Option<Windows>> {
        self.windows.subscribe()
    }

    /// Follows what is left on this computer's disk.
    pub fn room(&self) -> watch::Receiver<RoomLeft> {
        self.room.subscribe()
    }

    /// Looks at the room that is left where the engine's disk is, for as long as the daemon
    /// runs, and holds the machine while there is none. `free` says how much there is, where
    /// the system does, and `again` when to look again after that much.
    pub async fn watch_room(
        self: Arc<Self>,
        free: impl Fn() -> Option<u64>,
        again: impl Fn(u64) -> Duration,
    ) {
        let mut state = self.state();
        loop {
            state.borrow_and_update();
            let left = free();
            let is_up = self.state.borrow().is_up();
            self.room.send_if_modified(|room| {
                let before = *room;
                // Of no interest to who runs nothing, and a start is no reason to wait.
                *room = match left {
                    Some(left) if is_up => before.next(left, self.backend.waits_for_room()),
                    _ => RoomLeft::Enough,
                };
                if let Some(text) = room.text().filter(|_| *room != before) {
                    log!("{text}");
                }
                *room != before
            });
            if is_up && let Err(error) = self.hold_for_room().await {
                log!("no room: {error}");
            }
            let mut left = left.unwrap_or(u64::MAX);
            if is_up {
                left = left.saturating_sub(self.mind_room(left).await);
            }
            let again = again(left);
            // At once after a start.
            let _ = tokio::time::timeout(again, state.changed()).await;
        }
    }

    async fn mind_room(&self, free: u64) -> u64 {
        let machine = self.machine.lock().await.clone();
        let Some(machine) = machine else {
            return 0;
        };
        let minded = blocking(move || machine.mind_room(free)).await;
        minded.unwrap_or_else(|error| {
            log!("little room: {error}");
            0
        })
    }

    /// Freezes the machine while there is no room, and has it go on once there is.
    async fn hold_for_room(&self) -> io::Result<()> {
        let is_none = *self.room.borrow() == RoomLeft::None;
        if !is_none && !self.held.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut slot = self.machine.lock().await;
        let Some(machine) = self.live(&mut slot).await? else {
            return Ok(());
        };
        let state = *self.state.borrow();
        if is_none && state == EngineState::Running {
            blocking(move || machine.pause()).await?;
            self.held.store(true, Ordering::SeqCst);
            self.state.send_replace(EngineState::Frozen);
            log!("the {HOST} is frozen until there is room");
        } else if !is_none && state == EngineState::Frozen {
            self.resume(&machine).await?;
        }
        Ok(())
    }

    /// Nothing runs in a VM that is not there. The machines still are.
    fn forget_containers(&self) {
        self.note_containers(0, Mounts::default());
        self.note_windows(None);
        self.note_kubernetes(|now| {
            (now.cluster.state, now.cluster.pods, now.cluster.paused) = Default::default()
        });
        let mut machines = self.machines.borrow().clone();
        for machine in &mut machines {
            machine.without_the_vm();
        }
        self.note_machines(machines);
    }

    /// How many containers and machines run.
    fn running(&self) -> usize {
        let machines = self.machines.borrow();
        let machines = machines.iter().filter(|machine| machine.running).count();
        machines + self.containers.load(Ordering::SeqCst) as usize
    }

    /// After the feed said what runs, and whether Docker answers. What ends because the
    /// engine stops is still to return, and so is what has not started yet.
    pub fn note_busy(&self, docker: bool) {
        if *self.state.borrow() != EngineState::Running {
            return;
        }
        let docker = docker && self.off_for_now.load(Ordering::SeqCst) == 0;
        let kept = self.machines.borrow().iter().any(machine::Machine::returns);
        let busy = kept || self.running() > 0;
        if busy || docker {
            self.busy.send_replace(busy);
        }
    }

    /// Until the guard is dropped, containers may be off that ran and start again: that
    /// none runs says nothing meanwhile.
    pub fn keep_busy(self: &Arc<Self>) -> StillBusy<B> {
        self.off_for_now.fetch_add(1, Ordering::SeqCst);
        StillBusy {
            engine: self.clone(),
        }
    }

    /// Follows whether something runs that is to return after the daemon ended.
    pub fn busy(&self) -> watch::Receiver<bool> {
        self.busy.subscribe()
    }

    /// Follows the host folders and files the containers mount and the
    /// machines watch.
    pub fn mounts(&self) -> watch::Receiver<Mounts> {
        self.mounts.subscribe()
    }

    fn touch(&self) {
        *self.used.lock().expect("never poisoned") = Instant::now();
    }

    /// How long nothing has used the engine; `None` while a connection is
    /// open, or a window.
    pub(crate) fn quiet_for(&self) -> Option<Duration> {
        if self.active.load(Ordering::SeqCst) > 0 || programs(&self.windows.borrow()) > 0 {
            return None;
        }
        Some(self.used.lock().expect("never poisoned").elapsed())
    }

    /// Stops the VM once nothing has used it for `idle.after` and no container
    /// or Linux machine runs; freezes it instead, with some running, when the
    /// policy says so. For as long as the daemon runs.
    pub async fn watch_idle(self: Arc<Self>, idle: IdleConfig) {
        if idle.freeze == FreezePolicy::Never {
            return;
        }
        let tick = (idle.after / 4).clamp(Duration::from_secs(1), Duration::from_secs(30));
        loop {
            tokio::time::sleep(tick).await;
            let state = *self.state.borrow();
            if state == EngineState::Frozen {
                // Nobody has a connection to it that would break.
                let mut slot = self.machine.lock().await;
                if let Err(error) = self.live(&mut slot).await {
                    log!("idle: {error}");
                }
            }
            if state != EngineState::Running {
                continue;
            }
            if !self.quiet_for().is_some_and(|quiet| quiet >= idle.after) {
                continue;
            }
            let result = if self.running() == 0 {
                self.stop_if_idle(idle.after).await
            } else if idle.freeze == FreezePolicy::NoTraffic {
                self.freeze_if_idle(idle.after).await
            } else {
                Ok(())
            };
            if let Err(error) = result {
                log!("idle: {error}");
            }
        }
    }

    /// Checked again under the lock: a connection that started meanwhile
    /// counts, and one that comes after waits for the lock and finds the
    /// machine stopped or frozen.
    async fn stop_if_idle(&self, after: Duration) -> io::Result<()> {
        let mut slot = self.machine.lock().await;
        if !self.quiet_for().is_some_and(|quiet| quiet >= after)
            || self.running() > 0
            || *self.state.borrow() != EngineState::Running
        {
            return Ok(());
        }
        log!(
            "nothing used the {HOST} for {} s and nothing runs in it: stopping it",
            after.as_secs()
        );
        self.stop_locked(&mut slot).await
    }

    async fn freeze_if_idle(&self, after: Duration) -> io::Result<()> {
        let mut slot = self.machine.lock().await;
        let Some(machine) = self.live(&mut slot).await? else {
            return Ok(());
        };
        if !self.quiet_for().is_some_and(|quiet| quiet >= after)
            || *self.state.borrow() != EngineState::Running
        {
            return Ok(());
        }
        blocking(move || machine.pause()).await?;
        self.state.send_replace(EngineState::Frozen);
        log!(
            "nothing reached the containers for {} s: the {HOST} is frozen",
            after.as_secs()
        );
        Ok(())
    }

    /// Resumes a frozen machine and sets its clock, which stood still.
    async fn resume(&self, machine: &Arc<B::Machine>) -> io::Result<()> {
        let room = *self.room.borrow();
        if let (RoomLeft::None, Some(why)) = (room, room.text()) {
            return Err(io::Error::other(why));
        }
        let begin = Instant::now();
        blocking({
            let machine = machine.clone();
            move || machine.resume()
        })
        .await?;
        self.held.store(false, Ordering::SeqCst);
        self.state.send_replace(EngineState::Running);
        self.touch();
        if let Err(error) = set_clock(machine).await {
            log!("the guest's clock: {error}");
        }
        log!(
            "the {HOST} is resumed, in {} ms",
            begin.elapsed().as_millis()
        );
        Ok(())
    }

    /// Powers the guest off, so it can stop its environments cleanly, and
    /// kills the machine if it does not.
    pub async fn stop(&self) -> io::Result<()> {
        let mut slot = self.machine.lock().await;
        self.stop_locked(&mut slot).await
    }

    /// Before the daemon ends by a client's wish: fails while its disk gives space back, and
    /// otherwise nothing begins that any more.
    pub fn may_end(&self) -> io::Result<()> {
        // Held until it is written down: `stand_aside` changes it only before or after.
        let aside = self.aside.borrow();
        if aside.is_some() {
            return Err(io::Error::other(STAYS));
        }
        self.ends.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Whether it does not start any more.
    pub fn is_ending(&self) -> bool {
        self.ends.load(Ordering::SeqCst)
    }

    /// [`Self::stop`], for good, at the end of the daemon. Clients still come until the
    /// process is gone, and the next one would start the engine again behind its back.
    pub async fn end(&self) -> io::Result<()> {
        // Before the lock: who waits for it finds this too.
        self.ends.store(true, Ordering::SeqCst);
        // Where the system says so, it is not asked whether it may.
        let mut aside = self.aside.subscribe();
        if aside.borrow_and_update().is_some() {
            log!("the disk gives space back: stopping once that is done");
            let _ = aside.wait_for(Option::is_none).await;
        }
        self.stop().await
    }

    /// Stops for as long as `work` takes, which gets what the engine is made with. Who wants
    /// the engine meanwhile hears `why` at once. What ran returns with the next start.
    pub async fn stand_aside<R>(
        &self,
        why: &'static str,
        work: impl FnOnce(&B) -> R,
    ) -> io::Result<R> {
        /// Also when the work fails badly.
        struct Back<'a>(&'a watch::Sender<Option<&'static str>>);
        impl Drop for Back<'_> {
            fn drop(&mut self) {
                self.0.send_replace(None);
            }
        }
        let _back = {
            let mut slot = self.machine.lock().await;
            self.stop_locked(&mut slot).await?;
            // Still under the lock: who waits for it finds this.
            let goes = self.aside.send_if_modified(|aside| {
                let goes = !self.ends.load(Ordering::SeqCst);
                if goes {
                    *aside = Some(why);
                }
                goes
            });
            if !goes {
                return Err(io::Error::other("hideCore is stopping"));
            }
            Back(&self.aside)
        };
        Ok(tokio::task::block_in_place(|| work(&self.backend)))
    }

    /// Follows whether, and why, nothing starts it.
    pub fn aside(&self) -> watch::Receiver<Option<&'static str>> {
        self.aside.subscribe()
    }

    /// Follows what a start waits for.
    pub fn waits(&self) -> watch::Receiver<Option<String>> {
        self.waits.subscribe()
    }

    /// See [`Backend::disk`].
    pub fn disk(&self) -> Option<&dyn compact::Disk> {
        self.backend.disk()
    }

    /// [`Self::stop`], because the user wants nothing to run: it does not come back at
    /// the next login by itself.
    pub async fn put_to_sleep(&self) -> io::Result<()> {
        let mut slot = self.machine.lock().await;
        // It comes back by itself after that.
        if self.aside.borrow().is_some() {
            return Err(io::Error::other(STAYS));
        }
        self.stop_locked(&mut slot).await?;
        // Still under the lock: who wakes it up has the last word.
        self.busy.send_replace(false);
        Ok(())
    }

    async fn stop_locked(&self, slot: &mut Option<Arc<B::Machine>>) -> io::Result<()> {
        let Some(machine) = self.live(slot).await? else {
            return Ok(());
        };
        *slot = None;
        self.held.store(false, Ordering::SeqCst);
        // A frozen guest cannot take the power off. Without room, what is kept back is for this.
        if *self.state.borrow() == EngineState::Frozen {
            let machine = machine.clone();
            blocking(move || machine.resume()).await?;
        }
        self.state.send_replace(EngineState::Stopping);
        // One deadline for the whole clean stop: a guest stuck in a request
        // (a container waiting on a share) must not hold the Mac up.
        let deadline = Instant::now() + POWER_OFF_TIMEOUT;
        let asked = tokio::time::timeout_at(deadline.into(), async {
            let mut agent = Agent::greet(connect(&machine, AGENT_PORT).await?).await?;
            match agent.ask(&HostMessage::PowerOff).await? {
                AgentMessage::Done => Ok(()),
                other => Err(io::Error::other(format!("unexpected {other:?}"))),
            }
        })
        .await
        .unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "no answer in time")));
        if let Err(error) = &asked {
            log!("the guest did not take the power off ({error}): stopping it");
        }
        while asked.is_ok() && Instant::now() < deadline {
            let machine = machine.clone();
            if !blocking(move || Ok(machine.running())).await? {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let still = {
            let machine = machine.clone();
            blocking(move || Ok(machine.running())).await?
        };
        if still {
            blocking(move || machine.kill()).await?;
        }
        self.state.send_replace(EngineState::Stopped);
        self.forget_containers();
        log!("the {HOST} is stopped");
        Ok(())
    }
}

/// See [`Engine::activity`].
pub struct Activity<B: Backend> {
    engine: Arc<Engine<B>>,
}

impl<B: Backend> Drop for Activity<B> {
    fn drop(&mut self) {
        self.engine.touch();
        self.engine.active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// See [`Engine::keep_busy`].
pub struct StillBusy<B: Backend> {
    engine: Arc<Engine<B>>,
}

impl<B: Backend> Drop for StillBusy<B> {
    fn drop(&mut self) {
        self.engine.off_for_now.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn set_clock<M: Machine>(machine: &Arc<M>) -> io::Result<()> {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let mut agent = Agent::greet(connect(machine, AGENT_PORT).await?).await?;
    match agent
        .ask(&HostMessage::SetClock {
            secs: now.as_secs(),
            nanos: now.subsec_nanos(),
        })
        .await?
    {
        AgentMessage::Done => Ok(()),
        other => Err(io::Error::other(format!("unexpected {other:?}"))),
    }
}

/// Why a start is given up at the daemon's end.
pub fn stopping() -> io::Error {
    io::Error::other("hideCore is stopping")
}

/// The agent of a machine that starts, once it answers. Until then `last` is why it does not.
async fn greet<M: Machine>(machine: &Arc<M>, last: &mut Option<io::Error>) -> io::Result<Agent> {
    loop {
        match connect(machine, AGENT_PORT).await {
            Ok(stream) => return Agent::greet(stream).await,
            Err(error) => *last = Some(error),
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn connect<M: Machine>(machine: &Arc<M>, port: u32) -> io::Result<Stream> {
    let machine = machine.clone();
    let stream = blocking(move || machine.connect(port)).await?;
    ipc::adopt(stream)
}

async fn blocking<R: Send + 'static>(
    work: impl FnOnce() -> io::Result<R> + Send + 'static,
) -> io::Result<R> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}

#[cfg(test)]
pub(crate) mod tests {
    //! A machine that is only threads: its agent answers greetings and power
    //! offs, and its streams echo what they receive after their target.

    use hidecore_core::costs::Inside;
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicBool, AtomicU64};

    use hidecore_core::guest::{GUEST_PROTOCOL_VERSION, STREAM_PORT, StreamTarget};
    use hidecore_core::kubernetes::{Credentials, Room};
    use hidecore_core::machine::Progress;
    use hidecore_core::protocol::{FrameDecoder, encode};
    use hidecore_core::volumes::SnapshotJob;

    use super::*;

    #[derive(Default)]
    pub struct FakeBackend {
        pub boots: AtomicUsize,
        /// The Linux machines that its agent has.
        pub machines: Arc<std::sync::Mutex<Vec<machine::Machine>>>,
        pub lacks_kvm: std::sync::Mutex<Option<Lacks>>,
        pub waits_for_room: AtomicBool,
        pub cluster: Arc<FakeCluster>,
        /// Its machines never answer, as after a kernel panic, and say this of it.
        pub broken: std::sync::Mutex<Option<Option<String>>>,
        /// Its machines do not even get as far as running.
        pub hangs: AtomicBool,
        pub peers: Arc<FakePeers>,
    }

    /// What its agent does for the builders of other computers, and what it was asked.
    #[derive(Default)]
    pub struct FakePeers {
        /// Each request about builders, in order.
        pub asked: std::sync::Mutex<Vec<HostMessage>>,
        /// Each connection to a builder.
        pub built: std::sync::Mutex<Vec<StreamTarget>>,
        /// BuildKit is there.
        pub ready: AtomicBool,
        /// Why no builder comes to run.
        pub fails: std::sync::Mutex<Option<String>>,
        /// Why BuildKit does not come.
        pub no_buildkit: std::sync::Mutex<Option<String>>,
    }

    /// Where the API of its cluster is, and who may ask it.
    #[derive(Default)]
    pub struct FakeCluster(pub std::sync::Mutex<Option<(std::net::SocketAddr, Credentials)>>);

    pub struct FakeMachine {
        running: Arc<AtomicBool>,
        machines: Arc<std::sync::Mutex<Vec<machine::Machine>>>,
        cluster: Arc<FakeCluster>,
        peers: Arc<FakePeers>,
        pub paused: AtomicBool,
        /// How much is free, as it was last told.
        told: AtomicU64,
        broken: Option<Option<String>>,
    }

    impl Backend for Arc<FakeBackend> {
        type Machine = FakeMachine;

        fn boot(&self, _: &Waits, ends: &AtomicBool) -> io::Result<FakeMachine> {
            while self.hangs.load(Ordering::SeqCst) {
                if ends.load(Ordering::SeqCst) {
                    return Err(stopping());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            self.boots.fetch_add(1, Ordering::SeqCst);
            Ok(FakeMachine {
                machines: self.machines.clone(),
                cluster: self.cluster.clone(),
                peers: self.peers.clone(),
                running: Arc::new(AtomicBool::new(true)),
                paused: AtomicBool::new(false),
                told: AtomicU64::new(0),
                broken: self.broken.lock().unwrap().clone(),
            })
        }

        fn waits_for_room(&self) -> bool {
            self.waits_for_room.load(Ordering::SeqCst)
        }

        fn lacks_kvm(&self) -> Option<Lacks> {
            *self.lacks_kvm.lock().unwrap()
        }
    }

    impl Machine for FakeMachine {
        fn connect(&self, port: u32) -> io::Result<BlockingStream> {
            if self.broken.is_some() {
                while self.running() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                return Err(io::Error::other("the VM is off"));
            }
            let (ours, theirs) = BlockingStream::pair()?;
            let (running, machines) = (self.running.clone(), self.machines.clone());
            let cluster = self.cluster.clone();
            let peers = self.peers.clone();
            std::thread::spawn(move || match port {
                AGENT_PORT => agent(theirs, &running, &machines, &cluster, &peers),
                STREAM_PORT => echo(theirs, &cluster, &peers),
                _ => {}
            });
            Ok(ours)
        }

        fn running(&self) -> bool {
            self.running.load(Ordering::SeqCst)
        }

        fn broke(&self) -> Option<String> {
            self.broken.clone().flatten()
        }

        fn kill(&self) -> io::Result<()> {
            self.running.store(false, Ordering::SeqCst);
            Ok(())
        }

        fn pause(&self) -> io::Result<()> {
            self.paused.store(true, Ordering::SeqCst);
            Ok(())
        }

        fn resume(&self) -> io::Result<()> {
            self.paused.store(false, Ordering::SeqCst);
            Ok(())
        }

        fn mind_room(&self, free: u64) -> io::Result<u64> {
            self.told.store(free, Ordering::SeqCst);
            Ok(1 << 30)
        }

        fn usage(&self) -> Option<VmUsage> {
            Some(VmUsage {
                memory: 500 << 20,
                cpu: 7,
            })
        }
    }

    fn agent(
        mut stream: BlockingStream,
        running: &AtomicBool,
        machines: &std::sync::Mutex<Vec<machine::Machine>>,
        cluster: &FakeCluster,
        peers: &FakePeers,
    ) {
        let mut decoder = FrameDecoder::new();
        let mut buffer = [0; 4096];
        while let Ok(read) = stream.read(&mut buffer) {
            if read == 0 {
                return;
            }
            decoder.push(&buffer[..read]);
            while let Ok(Some(message)) = decoder.next_message::<HostMessage>() {
                let reply = match message {
                    HostMessage::Hello { .. } => AgentMessage::Hello {
                        version: GUEST_PROTOCOL_VERSION,
                        kernel: "fake".into(),
                        uptime_ms: 1,
                    },
                    HostMessage::PowerOff => {
                        running.store(false, Ordering::SeqCst);
                        AgentMessage::Done
                    }
                    HostMessage::StartMachine { name, .. } if name == "none" => {
                        AgentMessage::Error {
                            message: "no machine called none".into(),
                        }
                    }
                    HostMessage::Builders => {
                        AgentMessage::Builders(hidecore_core::builder::Builders {
                            ready: peers.ready.load(Ordering::SeqCst),
                            builders: Vec::new(),
                        })
                    }
                    message @ (HostMessage::StopBuilder { .. }
                    | HostMessage::DeleteBuilder { .. }
                    | HostMessage::DeleteBuilders) => {
                        peers.asked.lock().unwrap().push(message);
                        AgentMessage::Done
                    }
                    HostMessage::SetClock { .. }
                    | HostMessage::StartMachine { .. }
                    | HostMessage::StopKubernetes
                    | HostMessage::DeleteKubernetes
                    | HostMessage::SetWindows { .. }
                    | HostMessage::Trust { .. } => AgentMessage::Done,
                    HostMessage::KubernetesRoom => AgentMessage::KubernetesRoom(Room {
                        cluster: 3 << 20,
                        ..Room::default()
                    }),
                    HostMessage::KubernetesCredentials => AgentMessage::Kubernetes {
                        credentials: match &*cluster.0.lock().unwrap() {
                            Some((_, credentials)) => credentials.clone(),
                            None => Credentials {
                                authority: "QQ==".into(),
                                certificate: "Qg==".into(),
                                key: "Qw==".into(),
                            },
                        },
                    },
                    HostMessage::Subscribe => AgentMessage::Containers {
                        docker: false,
                        running: 0,
                        ports: Vec::new(),
                        mounts: Vec::new(),
                        sites: Vec::new(),
                        folders: Vec::new(),
                        machines: machines.lock().unwrap().clone(),
                        trouble: None,
                        kubernetes: Default::default(),
                        windows: Default::default(),
                    },
                    HostMessage::Costs => AgentMessage::Costs(Inside {
                        total: 4 << 30,
                        ..Inside::default()
                    }),
                    HostMessage::AreThere { mut paths } => {
                        paths.retain(|path| path != "/");
                        AgentMessage::Missing { paths }
                    }
                    _ => AgentMessage::Pong,
                };
                let _ = stream.write_all(&encode(&reply).expect("encodes"));
            }
        }
    }

    /// Leads to the cluster's API, as the agent does.
    fn lead(stream: BlockingStream, early: Vec<u8>, cluster: &FakeCluster) {
        let Some((api, _)) = *cluster.0.lock().unwrap() else {
            return;
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let api = tokio::net::TcpStream::connect(api).await.unwrap();
                let (reader, writer) = tokio::io::split(ipc::adopt(stream).unwrap());
                // What came together with the request goes first.
                let reader = tokio::io::AsyncReadExt::chain(io::Cursor::new(early), reader);
                let _ = hidecore_stream::relay(api, tokio::io::join(reader, writer)).await;
            });
    }

    /// A builder that says back what it hears. Told `end`, it says its last word and ends; told
    /// nothing more, it says one thing after it.
    fn build(stream: BlockingStream) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let (mut builder, plain) = tokio::io::duplex(1 << 16);
                let builds = async move {
                    let mut buffer = [0; 4096];
                    loop {
                        let read = builder.read(&mut buffer).await.unwrap_or(0);
                        let (last, over) = match &buffer[..read] {
                            [] => (&b"after you"[..], true),
                            b"end" => (&b"the last word"[..], true),
                            said => (said, false),
                        };
                        if builder.write_all(last).await.is_err() || over {
                            break;
                        }
                    }
                    let _ = builder.shutdown().await;
                };
                let stream = ipc::adopt(stream).unwrap();
                let _ = tokio::join!(builds, hidecore_stream::relay(plain, stream));
            });
    }

    fn echo(mut stream: BlockingStream, cluster: &FakeCluster, peers: &FakePeers) {
        let mut decoder = FrameDecoder::new();
        let mut buffer = [0; 4096];
        loop {
            let Ok(read) = stream.read(&mut buffer) else {
                return;
            };
            if read == 0 {
                return;
            }
            decoder.push(&buffer[..read]);
            match decoder.next_message() {
                Ok(Some(
                    StreamTarget::Docker | StreamTarget::Files { .. } | StreamTarget::Volume { .. },
                )) => break,
                Ok(Some(StreamTarget::PrepareBuilders)) => {
                    let text = "Downloading BuildKit".into();
                    let step = encode(&Progress::Step { text }).expect("encodes");
                    let _ = stream.write_all(&step);
                    let why = peers.no_buildkit.lock().unwrap().clone();
                    let end = match why {
                        Some(message) => Progress::Failed { message },
                        None => {
                            peers.ready.store(true, Ordering::SeqCst);
                            Progress::Done
                        }
                    };
                    let _ = stream.write_all(&encode(&end).expect("encodes"));
                    return;
                }
                Ok(Some(target @ StreamTarget::Builder { .. })) => {
                    peers.built.lock().unwrap().push(target);
                    let why = peers.fails.lock().unwrap().clone();
                    let answer = match &why {
                        Some(message) => AgentMessage::Error {
                            message: message.clone(),
                        },
                        None => AgentMessage::Done,
                    };
                    let _ = stream.write_all(&encode(&answer).expect("encodes"));
                    if why.is_none() {
                        build(stream);
                    }
                    return;
                }
                Ok(Some(StreamTarget::UsbThere { .. })) => {
                    let _ = stream.write_all(&encode(&AgentMessage::Done).expect("encodes"));
                    return;
                }
                // It never looks at the adapter.
                Ok(Some(StreamTarget::UsbSerial { .. })) => {
                    let _ = stream.write_all(&encode(&AgentMessage::Done).expect("encodes"));
                    let _ = std::io::copy(&mut stream, &mut std::io::sink());
                    return;
                }
                Ok(Some(StreamTarget::KubernetesApi { .. })) => {
                    return lead(stream, decoder.into_remaining(), cluster);
                }
                Ok(Some(StreamTarget::Session { .. } | StreamTarget::Desktop)) => {
                    let _ = stream.write_all(&encode(&AgentMessage::Done).expect("encodes"));
                    break;
                }
                Ok(Some(StreamTarget::NewMachine { machine })) => {
                    for progress in [Progress::Step { text: machine.name }, Progress::Done] {
                        let _ = stream.write_all(&encode(&progress).expect("encodes"));
                    }
                    return;
                }
                // It has to start what it stopped, also with nobody there any more.
                Ok(Some(StreamTarget::SnapshotJob { job, .. })) => {
                    let text = "Stopping db".into();
                    let step = encode(&Progress::Step { text }).expect("encodes");
                    // More than anything on the way has room for, if it is to talk a lot.
                    let talks =
                        matches!(job, SnapshotJob::Take { volume, .. } if volume == "talks");
                    for _ in 0..if talks { 100_000 } else { 1 } {
                        let _ = stream.write_all(&step);
                    }
                    let _ = std::io::copy(&mut stream, &mut std::io::sink());
                    std::thread::sleep(Duration::from_millis(500));
                    return;
                }
                Ok(Some(StreamTarget::Kubernetes { .. })) => {
                    let text = "Starting Kubernetes".into();
                    for progress in [Progress::Step { text }, Progress::Done] {
                        let _ = stream.write_all(&encode(&progress).expect("encodes"));
                    }
                    return;
                }
                _ => {}
            }
        }
        let early = std::mem::take(&mut decoder).into_remaining();
        let _ = stream.write_all(&early);
        let mut reader = stream.try_clone().expect("clones");
        let _ = std::io::copy(&mut reader, &mut stream);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn boots_once_and_stops() {
        let backend = Arc::new(FakeBackend::default());
        let engine = Engine::new(backend.clone());
        assert_eq!(engine.status().state, EngineState::Stopped);
        engine.machine().await.expect("boots");
        engine.machine().await.expect("still running");
        assert_eq!(backend.boots.load(Ordering::SeqCst), 1);
        assert_eq!(engine.status().state, EngineState::Running);
        engine.stop().await.expect("stops");
        assert_eq!(engine.status().state, EngineState::Stopped);
        // The next use boots it again.
        engine.machine().await.expect("boots again");
        assert_eq!(backend.boots.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn nothing_starts_it_once_the_daemon_ends() {
        let backend = Arc::new(FakeBackend::default());
        let engine = Engine::new(backend.clone());
        engine.machine().await.expect("boots");
        // One comes while it stops, and one after.
        let (ended, waited) = tokio::join!(biased; engine.end(), engine.machine());
        ended.expect("stops");
        assert!(waited.is_err());
        assert!(engine.connect(STREAM_PORT).await.is_err());
        assert_eq!(engine.status().state, EngineState::Stopped);
        assert_eq!(backend.boots.load(Ordering::SeqCst), 1);
    }

    /// Its connections hang then, for as long as the machine counts as running.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_guest_that_breaks_while_it_starts_keeps_nobody_waiting() {
        let backend = Arc::new(FakeBackend::default());
        *backend.broken.lock().unwrap() = Some(Some("no root".into()));
        let engine = Engine::new(backend.clone());
        let soon = Duration::from_secs(5);
        let refused = tokio::time::timeout(soon, engine.connect(STREAM_PORT)).await;
        assert_eq!(
            refused.expect("at once").unwrap_err().to_string(),
            "no root"
        );
        assert_eq!(engine.status().state, EngineState::Stopped);

        // One that says nothing of it does not hold the end of the daemon up, nor does one that
        // does not even run.
        *backend.broken.lock().unwrap() = Some(None);
        for hangs in [false, true] {
            backend.hangs.store(hangs, Ordering::SeqCst);
            let engine = Engine::new(backend.clone());
            let starts = tokio::spawn({
                let engine = engine.clone();
                async move { engine.connect(STREAM_PORT).await.map(|_| ()) }
            });
            let mut state = engine.state();
            let starting = state
                .wait_for(|state| *state == EngineState::Starting)
                .await;
            drop(starting.unwrap());
            let ended = tokio::time::timeout(soon, engine.end()).await;
            ended.expect("at once").unwrap();
            assert!(starts.await.unwrap().is_err());
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn every_boot_takes_the_certificates_there_are() {
        use crate::trust::tests::certificate;

        let engine = Engine::new(Arc::new(FakeBackend::default()));
        // Turned off.
        assert_eq!(engine.full_status().await.certificates, None);

        let here = Arc::new(std::sync::Mutex::new(Found {
            added: vec![certificate("A")],
            ..Found::default()
        }));
        let look: trust::Look = Arc::new({
            let here = here.clone();
            move || Ok(here.lock().unwrap().clone())
        });
        assert!(engine.trust.set(look).is_ok());
        let says = async |names: &[&str], changed| {
            let status = engine.full_status().await;
            let certificates = status.certificates.expect("turned on");
            assert_eq!(certificates.names, names);
            assert_eq!(certificates.changed, changed);
        };
        // What it would start with.
        says(&["A"], false).await;
        engine.machine().await.expect("boots");
        says(&["A"], false).await;
        here.lock().unwrap().added.push(certificate("B"));
        says(&["A"], true).await;
        engine.stop().await.expect("stops");
        says(&["A", "B"], false).await;
        engine.machine().await.expect("boots");
        says(&["A", "B"], false).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn boots_without_the_certificates_if_they_cannot_be_read() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        let look: trust::Look = Arc::new(|| Err(io::ErrorKind::PermissionDenied.into()));
        assert!(engine.trust.set(look).is_ok());
        engine.machine().await.expect("boots");
        let certificates = engine.full_status().await.certificates;
        assert_eq!(certificates.expect("turned on").names, [""; 0]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_machine_that_stopped_is_booted_again() {
        let backend = Arc::new(FakeBackend::default());
        let engine = Engine::new(backend.clone());
        let machine = engine.machine().await.expect("boots");
        machine.kill().expect("stops");
        engine.machine().await.expect("boots again");
        assert_eq!(backend.boots.load(Ordering::SeqCst), 2);
    }

    /// As `wsl --shutdown` ends it, or a box that is killed.
    #[tokio::test(flavor = "multi_thread")]
    async fn one_that_ends_by_itself_has_stopped_also_while_frozen() {
        let backend = Arc::new(FakeBackend::default());
        let engine = Engine::new(backend.clone());
        for (boots, frozen) in [(1, false), (3, true)] {
            let boot = async || {
                let machine = engine.machine().await.expect("boots");
                engine.note_containers(1, Mounts::default());
                engine.note_busy(true);
                if frozen {
                    engine
                        .freeze_if_idle(Duration::ZERO)
                        .await
                        .expect("freezes");
                    assert_eq!(engine.status().state, EngineState::Frozen);
                }
                machine.kill().expect("ends");
            };
            boot().await;
            // Who only wants it while it runs finds out, and does not start it.
            assert!(
                engine
                    .connect_up(AGENT_PORT)
                    .await
                    .expect("no error")
                    .is_none()
            );
            assert_eq!(engine.status().state, EngineState::Stopped);
            assert_eq!(engine.running(), 0);
            // It is to return with the daemon.
            assert!(*engine.busy().borrow());
            assert_eq!(backend.boots.load(Ordering::SeqCst), boots);
            // The next use starts it, and one that has ended can be stopped.
            boot().await;
            assert_eq!(backend.boots.load(Ordering::SeqCst), boots + 1);
            engine.stop().await.expect("stops");
            assert_eq!(engine.status().state, EngineState::Stopped);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_feeds_notice_that_it_ended() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        let machine = engine.machine().await.expect("boots");
        assert!(engine.connect_running(AGENT_PORT).await.unwrap().is_some());
        machine.kill().expect("ends");
        assert!(engine.connect_running(AGENT_PORT).await.unwrap().is_none());
        assert_eq!(engine.status().state, EngineState::Stopped);
        assert_eq!(engine.status().fell, Some(Fell::Ended));

        // Frozen, no feed is there to notice.
        let machine = engine.machine().await.expect("boots");
        assert_eq!(engine.status().fell, None);
        engine.note_containers(1, Mounts::default());
        tokio::spawn(engine.clone().watch_idle(idle(FreezePolicy::NoTraffic)));
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(engine.status().state, EngineState::Frozen);
        machine.kill().expect("ends");
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(engine.status().state, EngineState::Stopped);
    }

    fn idle(freeze: FreezePolicy) -> IdleConfig {
        IdleConfig {
            freeze,
            after: Duration::from_millis(200),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stops_when_nothing_runs() {
        let backend = Arc::new(FakeBackend::default());
        let engine = Engine::new(backend.clone());
        tokio::spawn(engine.clone().watch_idle(idle(FreezePolicy::NoContainers)));
        engine.machine().await.expect("boots");
        // An open connection keeps it running.
        let activity = engine.activity();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(engine.status().state, EngineState::Running);
        drop(activity);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(engine.status().state, EngineState::Stopped);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_ran_returns_with_the_daemon() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("returns");
        let pause = || tokio::time::sleep(Duration::from_millis(300));
        // A daemon's life: how often it boots by itself, and what it leaves.
        let live = async |feed: Option<(bool, u32)>| {
            let backend = Arc::new(FakeBackend::default());
            let engine = Engine::new(backend.clone());
            let keeping = tokio::spawn(crate::returns::keep(engine.clone(), file.clone()));
            pause().await;
            let boots = backend.boots.load(Ordering::SeqCst);
            if let Some((docker, containers)) = feed {
                engine.machine().await.expect("boots");
                engine.note_containers(containers, Mounts::default());
                engine.note_busy(docker);
            }
            engine.stop().await.expect("stops");
            // The feed's last words.
            engine.note_containers(0, Mounts::default());
            engine.note_busy(true);
            pause().await;
            keeping.abort();
            (boots, file.exists())
        };
        assert_eq!(live(None).await, (0, false));
        assert_eq!(live(Some((true, 1))).await, (0, true));
        assert_eq!(live(None).await, (1, true));
        // It ended before Docker had started them again.
        assert_eq!(live(Some((false, 0))).await, (1, true));
        assert_eq!(live(Some((true, 0))).await, (1, false));
        assert_eq!(live(None).await, (0, false));
    }

    #[tokio::test]
    async fn virtual_machines_are_chosen_only_where_they_can_run() {
        let backend = Arc::new(FakeBackend::default());
        let engine = Engine::new(backend.clone());
        let with = |virtual_machines| machine::Choices {
            virtual_machines,
            ..Default::default()
        };
        assert!(engine.may_choose("ubuntu", &with(true)).is_ok());
        *backend.lacks_kvm.lock().unwrap() = Some(Lacks::Permission);
        let refused = engine.may_choose("ubuntu", &with(true)).unwrap_err();
        assert!(refused.to_string().contains("udevadm"), "{refused}");
        assert!(engine.may_choose("ubuntu", &with(false)).is_ok());
        // From when it could: its other choices can still be made.
        let dev = machine::Machine {
            choices: with(true),
            ..a_machine(false)
        };
        engine.machines.send_replace(vec![dev]);
        assert!(engine.may_choose("ubuntu", &with(true)).is_ok());
        assert!(engine.may_choose("other", &with(true)).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_the_user_puts_to_sleep_does_not_return() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        for (asleep, returns) in [(false, true), (true, false)] {
            engine.machine().await.expect("boots");
            engine.note_containers(1, Mounts::default());
            engine.note_busy(true);
            if asleep {
                engine.put_to_sleep().await.expect("stops");
            } else {
                engine.stop().await.expect("stops");
            }
            assert_eq!(engine.status().state, EngineState::Stopped);
            assert_eq!(*engine.busy().borrow(), returns);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn containers_that_are_off_for_now_return() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        engine.machine().await.expect("boots");
        let runs = |containers| {
            engine.note_containers(containers, Mounts::default());
            engine.note_busy(true);
            *engine.busy().borrow()
        };
        assert!(runs(1));
        let still = engine.keep_busy();
        assert!(runs(0));
        drop(still);
        assert!(!runs(0));
        // What starts meanwhile counts.
        let _still = engine.keep_busy();
        assert!(runs(1));
    }

    pub fn a_machine(running: bool) -> machine::Machine {
        machine::Machine {
            name: "ubuntu".into(),
            distro: "ubuntu".into(),
            release: "26.04".into(),
            running,
            ports: Vec::new(),
            shells: 0,
            windows: 0,
            left: Vec::new(),
            rest: machine::Rest::default(),
            choices: machine::Choices::default(),
            ssh: Default::default(),
            commands: false,
            snapshots: Vec::new(),
            clones: false,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_machine_that_is_kept_returns_though_it_did_not_start_yet() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        engine.machine().await.expect("boots");
        let mut one = a_machine(false);
        for (keep, rest, returns) in [
            (Some(true), machine::Rest::WithTheVm, true),
            (Some(true), machine::Rest::Off, false),
            (None, machine::Rest::WithTheVm, false),
        ] {
            (one.choices.keep_running, one.rest) = (keep, rest);
            engine.note_machines(vec![one.clone()]);
            engine.note_busy(true);
            assert_eq!(*engine.busy().borrow(), returns);
        }
    }

    #[tokio::test]
    async fn a_cluster_that_is_paused_was_not_used_by_that() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        engine.note_containers(4, Mounts::default());
        tokio::time::sleep(Duration::from_millis(50)).await;
        let quiet = engine.quiet_for().unwrap();
        engine.note_still_pods(0);
        engine.note_containers(0, Mounts::default());
        assert!(engine.running() == 0 && engine.quiet_for().unwrap() >= quiet);
        // One that goes on was.
        engine.note_containers(4, Mounts::default());
        assert!(engine.quiet_for().unwrap() < quiet);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn containers_keep_it_running_or_frozen() {
        let backend = Arc::new(FakeBackend::default());
        let engine = Engine::new(backend.clone());
        tokio::spawn(engine.clone().watch_idle(idle(FreezePolicy::NoContainers)));
        engine.machine().await.expect("boots");
        engine.note_containers(1, Mounts::default());
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(engine.status().state, EngineState::Running);
        // And so does a Linux machine.
        engine.note_machines(vec![a_machine(true)]);
        engine.note_containers(0, Mounts::default());
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(engine.status().state, EngineState::Running);
        engine.stop().await.expect("stops");
        assert!(!engine.status().environments[0].running);
        assert_eq!(*engine.machines().borrow(), [a_machine(false)]);
        assert_eq!(engine.status().environments[1].name, "ubuntu");

        let engine = Engine::new(backend.clone());
        tokio::spawn(engine.clone().watch_idle(idle(FreezePolicy::NoTraffic)));
        let machine = engine.machine().await.expect("boots");
        engine.note_containers(1, Mounts::default());
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(engine.status().state, EngineState::Frozen);
        assert!(machine.paused.load(Ordering::SeqCst));
        // Docker did not stop with it.
        assert!(engine.status().environments[0].running);
        // The next use resumes it, without a new boot.
        let boots = backend.boots.load(Ordering::SeqCst);
        engine.machine().await.expect("resumes");
        assert_eq!(engine.status().state, EngineState::Running);
        assert!(!machine.paused.load(Ordering::SeqCst));
        assert_eq!(backend.boots.load(Ordering::SeqCst), boots);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn without_room_it_stands_still_until_there_is_some() {
        use hidecore_core::room::{LITTLE, NONE};

        let backend = Arc::new(FakeBackend::default());
        backend.waits_for_room.store(true, Ordering::SeqCst);
        let engine = Engine::new(backend.clone());
        let free = Arc::new(AtomicU64::new(LITTLE - 1));
        let left = free.clone();
        let every = Duration::from_millis(5);
        let looks = move || Some(left.load(Ordering::SeqCst));
        let reserved = Arc::new(AtomicBool::new(false));
        let again = {
            let reserved = reserved.clone();
            move |left| {
                reserved.fetch_or(left == LITTLE + 1 - (1 << 30), Ordering::SeqCst);
                every
            }
        };
        tokio::spawn(engine.clone().watch_room(looks, again));
        let mut room = engine.room();
        tokio::time::sleep(every * 10).await;
        assert_eq!(engine.status().room, RoomLeft::Enough);
        let machine = engine.machine().await.expect("boots");
        room.wait_for(|room| *room == RoomLeft::Little)
            .await
            .unwrap();
        // Nothing new while it stays about so.
        free.store(LITTLE + 1, Ordering::SeqCst);
        tokio::time::sleep(every * 10).await;
        assert!(!room.has_changed().unwrap());
        // The machine knows, and when to look again goes by what it says.
        assert_eq!(machine.told.load(Ordering::SeqCst), LITTLE + 1);
        assert!(reserved.load(Ordering::SeqCst));

        let mut state = engine.state();
        free.store(NONE - 1, Ordering::SeqCst);
        let is = |wanted| move |state: &EngineState| *state == wanted;
        state.wait_for(is(EngineState::Frozen)).await.unwrap();
        assert!(machine.paused.load(Ordering::SeqCst));
        let Err(why) = engine.machine().await else {
            panic!("it was resumed")
        };
        assert_eq!(why.to_string(), RoomLeft::None.text().unwrap());
        assert!(machine.paused.load(Ordering::SeqCst));
        free.store(LITTLE * 2, Ordering::SeqCst);
        state.wait_for(is(EngineState::Running)).await.unwrap();
        assert!(!machine.paused.load(Ordering::SeqCst));
        engine.machine().await.expect("runs");

        // The user can always stop it, and what was full then is no matter for a start.
        free.store(NONE - 1, Ordering::SeqCst);
        state.wait_for(is(EngineState::Frozen)).await.unwrap();
        engine.stop().await.expect("stops");
        room.wait_for(|room| *room == RoomLeft::Enough)
            .await
            .unwrap();
        engine.machine().await.expect("boots again");
        state.wait_for(is(EngineState::Frozen)).await.unwrap();

        // One that has nothing to lose is only told.
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        let left = free.clone();
        let looks = move || Some(left.load(Ordering::SeqCst));
        tokio::spawn(engine.clone().watch_room(looks, move |_| every));
        engine.machine().await.expect("boots");
        let mut room = engine.room();
        room.wait_for(|room| *room == RoomLeft::Little)
            .await
            .unwrap();
        tokio::time::sleep(every * 10).await;
        assert_eq!(engine.status().state, EngineState::Running);
    }
}
