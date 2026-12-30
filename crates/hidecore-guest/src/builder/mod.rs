//! Builders for the user's other computers (ADR 0045, 5): each such computer has a BuildKit of its own
//! here, and nothing else of this one.
//!
//! It runs in a box as a Linux machine does ([`crate::machine::launch`]), but behind a gate of its own
//! ([`gate`]), and with nothing of the user's: no folder, no device, no way to ask for
//! anything. What it runs is read-only in there, and comes from the engine's own system and from
//! BuildKit's image. What it writes is in one folder on the disk.
//!
//! Its box is what holds, also if somebody in there becomes its root and takes BuildKit over: nothing that
//! comes out of it is trusted here.

use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use hidecore_core::builder::{Builder, Builders as All, Limits, Reach, Whose};
use hidecore_core::machine::Progress;
use hidecore_core::subids;
use hidecore_grpc::gate::{Keeper, Verdict};
use hidecore_guest::copy;
use hidecore_guest::held::{MOST_OPEN, held};
use hidecore_guest::ids::{self, Ids};
use hidecore_guest::images::Images;
use hidecore_guest::remove::remove_all;
use hidecore_guest::root::Root;
use rustix::fs::{FileType, Mode, OFlags, fstat, statvfs, syncfs};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, socket_with};
use serde::{Deserialize, Serialize};
use tokio::net::UnixStream;

use crate::init::{BASE, DATA, TRUST, boxed, delegate_controllers};
use crate::machine::launch::Launch;
use crate::machine::net::Way;
use crate::machine::{self, Machines, STATE, TAKING};
use crate::reaper::{Exit, reaper};
use crate::{agent, environment};
use gate::Open;

pub mod gate;

/// BuildKit 0.35.2, for both processors.
const IMAGE: &str = "docker.io/moby/buildkit@sha256:806a47f64ca083ba5729962932a9a5221cce2caf09948e20e671161835091f0c";
const VERSION: &str = "0.35.2";

/// What is taken from the image. It has more, which the engine's own system has too, or which is of no
/// use here.
const PROGRAMS: [&str; 5] = [
    "buildkitd",
    "buildkit-cni-bridge",
    "buildkit-cni-firewall",
    "buildkit-cni-host-local",
    "buildkit-cni-loopback",
];

/// The engine's folders that a builder's programs are in, with `git`, `ssh` and `runc`.
const SYSTEM: [&str; 4] = ["/bin", "/sbin", "/lib", "/usr"];

/// Where the builders' cgroups live, in one that has the limits for all of them.
const CGROUPS: &str = "/sys/fs/cgroup/builders";

/// The builders' folder on the data disk, and in it the one of BuildKit's programs.
const FOLDER: &str = "builders";
const PROGRAM: &str = "program";

/// The calls that a build makes, and no others. Missing are those that look at what else is built and
/// was, that delete, and that run a program in a build: `docker buildx debug` needs that, and
/// it would be a shell on this computer.
const CALLS: [&str; 16] = [
    "/moby.buildkit.v1.Control/Info",
    "/moby.buildkit.v1.Control/ListWorkers",
    "/moby.buildkit.v1.Control/Session",
    "/moby.buildkit.v1.Control/Solve",
    "/moby.buildkit.v1.Control/Status",
    "/moby.buildkit.v1.frontend.LLBBridge/Evaluate",
    "/moby.buildkit.v1.frontend.LLBBridge/Inputs",
    "/moby.buildkit.v1.frontend.LLBBridge/Ping",
    "/moby.buildkit.v1.frontend.LLBBridge/ReadDir",
    "/moby.buildkit.v1.frontend.LLBBridge/ReadFile",
    "/moby.buildkit.v1.frontend.LLBBridge/ResolveImageConfig",
    "/moby.buildkit.v1.frontend.LLBBridge/ResolveSourceMeta",
    "/moby.buildkit.v1.frontend.LLBBridge/Return",
    "/moby.buildkit.v1.frontend.LLBBridge/Solve",
    "/moby.buildkit.v1.frontend.LLBBridge/StatFile",
    "/moby.buildkit.v1.frontend.LLBBridge/Warn",
];

/// What it runs: BuildKit, below something that waits for what it leaves behind. The kernel hands controllers
/// down only from a cgroup that no process is in.
const SCRIPT: &str = "\
set -e
groups=/sys/fs/cgroup
mkdir -p $groups/init /root
echo 0 >$groups/init/cgroup.procs
for one in $(cat $groups/cgroup.controllers); do
  echo +$one >$groups/cgroup.subtree_control 2>/dev/null || true
done
rm -rf /tmp
mkdir -m 1777 /tmp
export HOME=/root PATH=/opt/buildkit:$PATH
exec docker-init -s -- buildkitd --config /etc/buildkit/buildkitd.toml
";

const SOCKET: &str = "buildkitd.sock";

/// How long one has to come up, on a computer that is busy.
const UP: Duration = Duration::from_secs(60);

/// How long one stays without a connection: the next build begins at once, with its cache in memory.
const RESTS: Duration = Duration::from_secs(300);

/// How often the disk is looked at while one runs.
const LOOK: Duration = Duration::from_millis(250);

/// Between two tries to clear away what does not go.
const AGAIN: Duration = Duration::from_secs(1);

/// What a builder leaves free on the disk in any case.
const LEFT: u64 = 2 << 30;

/// More than any build has at once, and less than would be in the computer's way.
const PROCESSES: u32 = 16_384;

/// The kernel has one table of connections for these, the containers and the machines. No build
/// has as many at once.
const CONNECTIONS: u64 = 8192;

/// How far down the cgroups of one are looked through.
const DEPTH: usize = 64;

/// How deep and how many the cgroups can be that one makes in its own.
const BELOW: [(&str, &str); 2] = [
    ("cgroup.max.depth", "32"),
    ("cgroup.max.descendants", "2000"),
];

/// More files than any build has: adding them up would take too long and too much memory.
const MOST_FILES: u64 = 2_000_000;

/// The same for what the names of its folders take while they are added up.
const MOST_NAMES: usize = 64 << 20;

const STEPS: [&str; 2] = ["Downloading BuildKit", "Unpacking it"];

/// What is written down beside a builder's files.
#[derive(Serialize, Deserialize)]
struct File {
    /// By which it has its user IDs.
    number: u32,
}

#[derive(Default)]
pub struct Builders {
    machines: Arc<Machines>,
    /// Those that are here in this run, and may run.
    known: Mutex<BTreeMap<Whose, Arc<One>>>,
    /// Held while BuildKit is got or deleted.
    program: tokio::sync::Mutex<()>,
    /// Set for good when all of them are to end.
    closing: Arc<AtomicBool>,
}

/// The builder of one computer.
#[derive(Default)]
struct One {
    /// Held while one starts.
    run: Mutex<Option<Running>>,
    /// Whose turn it is among those who ask for it, and the last that failed, and when. They wait
    /// here: each that waited for `run` would hold a thread.
    asking: Arc<tokio::sync::Mutex<Option<(Instant, String)>>>,
    /// The last run, also one that still starts: it can be told to end without waiting for `run`.
    turn: Mutex<Option<Arc<Turn>>>,
    /// Changed after `run`, and read without waiting for one that starts.
    seen: Mutex<Seen>,
    /// How often it was told to end.
    count: AtomicU64,
}

#[derive(Clone, Default)]
struct Seen {
    runs: bool,
    size: Option<u64>,
    /// Its files are being added up, or were.
    counted: bool,
    /// Why the last one was ended, if it was not for want of work.
    trouble: Option<String>,
}

impl One {
    fn run(&self) -> MutexGuard<'_, Option<Running>> {
        self.run.lock().expect("never poisoned")
    }

    fn turn(&self) -> MutexGuard<'_, Option<Arc<Turn>>> {
        self.turn.lock().expect("never poisoned")
    }

    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().expect("never poisoned")
    }

    fn count(&self) -> u64 {
        self.count.load(Ordering::SeqCst)
    }

    /// Fails if it was told to end since `count` was read.
    fn unless_stopped(&self, count: u64) -> io::Result<()> {
        if self.count() == count {
            Ok(())
        } else {
            Err(io::Error::other("it was stopped"))
        }
    }

    /// Tells it to end, and does not wait.
    fn ask(&self) {
        self.count.fetch_add(1, Ordering::SeqCst);
        let turn = self.turn().clone();
        if let Some(turn) = turn {
            turn.ask();
        }
    }

    /// Ends it, also one that starts. None starts while what is returned is held.
    fn halt(&self) -> MutexGuard<'_, Option<Running>> {
        self.ask();
        let mut run = self.run();
        run.take();
        // One may have begun to start while this waited.
        let turn = self.turn().clone();
        if let Some(turn) = turn {
            turn.ask();
            turn.until_ended();
        }
        run
    }
}

struct Running {
    /// Held by the thread that ends it, so it goes when the builder has ended.
    gate: Weak<Open>,
    reach: Reach,
    /// The folder that its socket is in.
    shared: PathBuf,
    /// Of the disk.
    limit: Arc<AtomicU64>,
    turn: Arc<Turn>,
}

impl Running {
    /// Gives it the limits of now. Says no if its gate is gone: it is going down.
    fn adjust(&mut self, reach: &Reach, disk: u64) -> io::Result<bool> {
        let Some(gate) = self.gate.upgrade() else {
            return Ok(false);
        };
        if self.reach != *reach {
            gate.allow(reach)?;
            self.reach = reach.clone();
        }
        self.limit.store(disk, Ordering::SeqCst);
        Ok(true)
    }
}

/// One run of a builder: its connections, and how it ends.
struct Turn {
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    /// How many connections it has.
    uses: usize,
    /// When the run began, then when a connection last ended.
    last: Instant,
    /// No connection begins any more.
    ending: bool,
    ended: bool,
    /// Why it ended by itself, for those whose calls end with it.
    trouble: Option<String>,
}

/// One connection.
pub struct Use {
    turn: Arc<Turn>,
}

impl Turn {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                uses: 0,
                last: Instant::now(),
                ending: false,
                ended: false,
                trouble: None,
            }),
            changed: Condvar::new(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("never poisoned")
    }

    fn begin(self: &Arc<Self>) -> Option<Use> {
        let mut state = self.state();
        if state.ending {
            return None;
        }
        state.uses += 1;
        Some(Use { turn: self.clone() })
    }

    /// Ends it if it had no connection for long, in one step, so that none begins meanwhile.
    fn end_if_rested(&self) -> bool {
        let mut state = self.state();
        let rested = state.uses == 0 && state.last.elapsed() > RESTS;
        state.ending |= rested;
        rested
    }

    fn ask(&self) {
        self.state().ending = true;
        self.changed.notify_all();
    }

    /// Said by the thread that ends it, before it clears anything.
    fn ending(&self, trouble: Option<String>) {
        self.state().trouble = trouble;
        self.ask();
    }

    fn is_ending(&self) -> bool {
        self.state().ending
    }

    fn ended(&self) {
        let mut state = self.state();
        state.ending = true;
        state.ended = true;
        self.changed.notify_all();
    }

    fn until_ended(&self) {
        let state = self.state();
        let ended = self.changed.wait_while(state, |state| !state.ended);
        drop(ended.expect("never poisoned"));
    }

    /// Waits for a while, or until it is to end.
    fn wait(&self, time: Duration) -> bool {
        let state = self.state();
        let (state, _) = self
            .changed
            .wait_timeout_while(state, time, |state| !state.ending)
            .expect("never poisoned");
        state.ending
    }

    fn why(&self) -> String {
        let trouble = self.state().trouble.clone();
        trouble.unwrap_or_else(|| "it was stopped".to_owned())
    }
}

impl Drop for Use {
    fn drop(&mut self) {
        let mut state = self.turn.state();
        state.uses -= 1;
        state.last = Instant::now();
    }
}

impl Keeper for Use {
    fn judge(&self, path: &str) -> Verdict {
        if CALLS.contains(&path) {
            Verdict::Pass
        } else {
            Verdict::Refuse("hideCore lets other computers build, and nothing else")
        }
    }

    fn gone(&self) -> String {
        format!("BuildKit ended on the other computer: {}", self.turn.why())
    }
}

fn folder() -> PathBuf {
    Path::new(DATA).join(FOLDER)
}

fn place(whose: &Whose) -> PathBuf {
    folder().join(whose.to_string())
}

fn programs() -> PathBuf {
    folder().join(PROGRAM)
}

/// What it is called where machines have their names, which none of them can have.
fn name(whose: &Whose) -> String {
    format!(".builder-{whose}")
}

/// Those that have a folder.
fn all() -> io::Result<Vec<Whose>> {
    let entries = match fs::read_dir(folder()) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut all = Vec::new();
    for entry in entries {
        // Beside them are the programs, and what is being deleted.
        if let Ok(name) = entry?.file_name().into_string()
            && let Ok(whose) = name.try_into()
        {
            all.push(whose);
        }
    }
    Ok(all)
}

/// The numbers that they have, which no machine can have.
pub fn numbers() -> io::Result<Vec<u32>> {
    let mut numbers = Vec::new();
    for whose in all()? {
        numbers.extend(number(&whose)?);
    }
    Ok(numbers)
}

fn number(whose: &Whose) -> io::Result<Option<u32>> {
    number_in(&place(whose).join("builder.json"))
}

fn number_in(file: &Path) -> io::Result<Option<u32>> {
    // One that is damaged stops new machines too: it has to be found.
    let named =
        |error: io::Error| io::Error::new(error.kind(), format!("{}: {error}", file.display()));
    match fs::read(file) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        text => {
            let text = text.map_err(named)?;
            let read: File = serde_json::from_slice(&text).map_err(|error| named(error.into()))?;
            Ok(Some(read.number))
        }
    }
}

impl Builders {
    pub fn new(machines: Arc<Machines>) -> Self {
        Self {
            machines,
            ..Self::default()
        }
    }

    /// Clears away what an earlier run left half deleted.
    pub fn load(&self) -> io::Result<()> {
        if !folder().exists() {
            return Ok(());
        }
        fs::set_permissions(folder(), fs::Permissions::from_mode(0o700))?;
        let mut left = Vec::new();
        for entry in fs::read_dir(folder())? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with('.') {
                left.push(entry.path());
            }
        }
        remove_later(left);
        Ok(())
    }

    fn one(&self, whose: &Whose) -> Arc<One> {
        let mut known = self.known.lock().expect("never poisoned");
        known.entry(whose.clone()).or_default().clone()
    }

    pub fn look(&self) -> io::Result<All> {
        let builders = all()?.into_iter().map(|whose| {
            let one = self.one(&whose);
            count(&one, &whose, &self.closing);
            let seen = one.seen().clone();
            Builder {
                whose,
                runs: seen.runs,
                size: seen.size,
                trouble: seen.trouble,
            }
        });
        Ok(All {
            ready: programs().join(VERSION).exists(),
            builders: builders.collect(),
        })
    }

    /// Gets BuildKit, or finds that it is here. Given up once `gone` is over.
    pub async fn prepare(
        &self,
        mut tell: impl FnMut(Progress),
        gone: impl Future<Output = ()>,
    ) -> io::Result<()> {
        let _getting = self.program.lock().await;
        if programs().join(VERSION).exists() {
            return Ok(());
        }
        // Only the download is given up: what follows holds the image open and has to close it.
        let images = tokio::select! {
            images = pull(&mut tell) => images?,
            () = gone => return Err(io::Error::other("given up")),
        };
        take(&images, &mut tell).await
    }

    /// [`Builders::connect`] for a caller that may wait, one at a time for each builder, and on one
    /// thread. `None` if `gone` is over first: then nothing is started for that caller.
    pub async fn connect_in_turn(
        self: &Arc<Self>,
        whose: Whose,
        limits: Limits,
        reach: Reach,
        gone: impl Future<Output = ()>,
    ) -> io::Result<Option<(PathBuf, Use)>> {
        let one = self.one(&whose);
        let this = self.clone();
        let connect = move || this.connect(&whose, limits, &reach);
        in_turn(&one, gone, connect).await
    }

    /// Has one run, and says where its socket is. It waits, on a thread that may.
    pub fn connect(
        &self,
        whose: &Whose,
        limits: Limits,
        reach: &Reach,
    ) -> io::Result<(PathBuf, Use)> {
        self.open()?;
        limit(limits)?;
        let one = self.one(whose);
        let count = one.count();
        // Again: `stop_all` may have listed them before this one was there.
        self.open()?;
        let mut run = one.run();
        one.unless_stopped(count)?;
        if let Some(running) = &mut *run
            && let Some(using) = running.turn.begin()
            && running.adjust(reach, limits.disk)?
        {
            return Ok((running.shared.clone(), using));
        }
        if let Some(running) = run.take() {
            running.turn.until_ended();
        }
        let begin = Instant::now();
        let running = self.start(whose, &one, limits, reach, count)?;
        if let Err(error) = one.unless_stopped(count) {
            running.turn.ask();
            running.turn.until_ended();
            return Err(error);
        }
        // Kept also if it ends already: the next one waits until it has.
        let running = run.insert(running);
        let Some(using) = running.turn.begin() else {
            let why = running.turn.why();
            return Err(io::Error::other(format!("BuildKit ended: {why}")));
        };
        log!("builder {whose}: up in {} ms", begin.elapsed().as_millis());
        Ok((running.shared.clone(), using))
    }

    fn open(&self) -> io::Result<()> {
        if self.closing.load(Ordering::SeqCst) {
            Err(io::Error::other("hideCore is stopping"))
        } else {
            Ok(())
        }
    }

    fn start(
        &self,
        whose: &Whose,
        one: &Arc<One>,
        limits: Limits,
        reach: &Reach,
        count: u64,
    ) -> io::Result<Running> {
        let turn = Turn::new();
        *one.turn() = Some(turn.clone());
        // A stop that came before the turn was there did not reach it.
        if one.count() != count {
            turn.ask();
        }
        let cgroup = Path::new(CGROUPS).join(whose.to_string());
        let booted = self.boot(whose, one, limits, reach, &turn);
        let (watched, running, exit) = booted.inspect_err(|_| {
            if let Err(error) = machine::clear_at(&cgroup, &name(whose)) {
                log!("builder {whose}: {error}");
            }
            turn.ended();
        })?;
        {
            let mut seen = one.seen();
            seen.runs = true;
            seen.trouble = None;
        }
        std::thread::spawn(move || watched.watch(&exit));

        let up = || answers(&running.shared).is_ok();
        if wait_up(&turn, UP, up) {
            return Ok(running);
        }
        let late = !turn.is_ending();
        turn.ask();
        turn.until_ended();
        let why = if late {
            format!("nothing for {} s", UP.as_secs())
        } else {
            turn.why()
        };
        Err(io::Error::other(format!("BuildKit did not start: {why}")))
    }

    /// Makes all that one needs, and starts its launcher. What it made stays if it fails.
    fn boot(
        &self,
        whose: &Whose,
        one: &Arc<One>,
        limits: Limits,
        reach: &Reach,
        turn: &Arc<Turn>,
    ) -> io::Result<(Watched, Running, Receiver<Exit>)> {
        let go_on = || match turn.is_ending() {
            true => Err(io::Error::other("it was stopped")),
            false => Ok(()),
        };
        let programs = programs().join(VERSION);
        if !programs.exists() {
            return Err(io::Error::other("hideCore does not have BuildKit yet"));
        }
        let ids = Ids::of(self.settle(whose)?, false, boxed());
        let root = place(whose).join("root");
        if !root.exists() {
            fs::create_dir(&root)?;
            chown(&root, ids.on_disk(0))?;
        }
        go_on()?;
        let gate = Arc::new(Open::new(reach)?);
        let name = name(whose);
        let state = Path::new(STATE).join(&name);
        let etc = state.join("etc");
        let mut only: Vec<_> = SYSTEM
            .iter()
            .map(|folder| (in_base(folder), (*folder).to_owned()))
            .collect();
        only.push((programs, "/opt/buildkit".to_owned()));
        for (file, _) in files(limits)? {
            only.push((etc.join(name_of(file)), file.to_owned()));
        }
        let launch = Launch {
            name,
            ids,
            root: root.clone(),
            shares: Vec::new(),
            hidden: Vec::new(),
            way: Way::Gate(gate.gate.clone()),
            cgroup: Path::new(CGROUPS).join(whose.to_string()),
            only: Some(only),
            kvm: false,
            system: None,
            script: SCRIPT.to_owned(),
        };
        let file = machine::prepare(&launch)?;
        fs::create_dir(&etc)?;
        for (file, text) in files(limits)? {
            fs::write(etc.join(name_of(file)), text)?;
        }
        ids.files(&root)?
            .link("/run/hidecore/network/resolv.conf", "/etc/resolv.conf")?;
        let shared = state.join("shared");
        chown(&shared, ids.outside(0))?;
        fs::create_dir(&launch.cgroup)?;
        fs::write(launch.cgroup.join("pids.max"), PROCESSES.to_string())?;
        for (file, value) in BELOW {
            set_if_there(&launch.cgroup.join(file), value)?;
        }

        go_on()?;
        let mut command = machine::launcher(&file);
        // It says when a machine is up, to nobody here, and ends if that cannot be said.
        let command = command.stdout(Stdio::null()).stderr(Stdio::piped());
        let mut spawned = reaper().spawn(command)?;
        let said = Arc::new(Mutex::new(VecDeque::new()));
        let output = spawned.stderr.take().expect("a pipe");
        let keep = said.clone();
        std::thread::spawn(move || keep_last(output, &keep));

        let limit = Arc::new(AtomicU64::new(limits.disk));
        let running = Running {
            gate: Arc::downgrade(&gate),
            reach: reach.clone(),
            shared,
            limit: limit.clone(),
            turn: turn.clone(),
        };
        let watched = Watched {
            whose: whose.clone(),
            one: one.clone(),
            turn: turn.clone(),
            disk: Disk::new(root, launch.cgroup.clone(), limit),
            said,
            launch,
            gate,
            closing: self.closing.clone(),
        };
        Ok((watched, running, spawned.exit))
    }

    /// The user IDs of one, with a folder in which that is written down.
    fn settle(&self, whose: &Whose) -> io::Result<u32> {
        let _taking = TAKING.lock().expect("never poisoned");
        let room = ids::room(boxed())?;
        if let Some(number) = number(whose)? {
            return if number < room {
                Ok(number)
            } else {
                Err(io::Error::other(subids::MISSING))
            };
        }
        // From the other end than the machines.
        let taken = [self.machines.numbers(), numbers()?].concat();
        let number = (0..room).rev().find(|number| !taken.contains(number));
        let number = number.ok_or_else(|| io::Error::other(subids::MISSING))?;
        let place = place(whose);
        fs::create_dir_all(&place)?;
        fs::set_permissions(folder(), fs::Permissions::from_mode(0o700))?;
        let text = serde_json::to_vec(&File { number }).map_err(io::Error::other)?;
        let new = place.join("new");
        fs::write(&new, text)?;
        fs::File::open(&new)?.sync_all()?;
        fs::rename(new, place.join("builder.json"))?;
        Ok(number)
    }

    /// Ends one with its connections.
    pub fn stop(&self, whose: &Whose) {
        drop(self.one(whose).halt());
    }

    /// Ends all of them, for a VM that powers off.
    pub fn stop_all(&self) {
        self.closing.store(true, Ordering::SeqCst);
        let known: Vec<_> = {
            let known = self.known.lock().expect("never poisoned");
            known.values().cloned().collect()
        };
        // All are told before any is waited for.
        for one in &known {
            one.ask();
        }
        for one in &known {
            drop(one.halt());
        }
    }

    /// Ends one and deletes it. It is gone at once; its space comes back in the background.
    pub fn delete(&self, whose: &Whose) -> io::Result<()> {
        // It stays in `known`: another connection may hold it.
        let one = self.one(whose);
        let _run = one.halt();
        throw_away(&place(whose))?;
        *one.seen() = Seen::default();
        Ok(())
    }

    /// Deletes all of them, and BuildKit.
    pub async fn delete_all(self: &Arc<Self>) -> io::Result<()> {
        let _getting = self.program.lock().await;
        let this = self.clone();
        let deleting = tokio::task::spawn_blocking(move || {
            for whose in all()? {
                this.delete(&whose)?;
            }
            throw_away(&programs())
        });
        deleting.await.map_err(io::Error::other)?
    }
}

/// Runs `start` when no other of this builder's runs. Who was waiting when one failed gets the
/// same failure: starting again would take as long, and end as it did.
async fn in_turn<T: Send + 'static>(
    one: &One,
    gone: impl Future<Output = ()>,
    start: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<Option<T>> {
    let began = Instant::now();
    let mut failed = tokio::select! {
        biased;
        () = gone => return Ok(None),
        failed = one.asking.clone().lock_owned() => failed,
    };
    if let Some((when, why)) = &*failed
        && *when >= began
    {
        return Err(io::Error::other(why.clone()));
    }
    // The turn goes with the thread, also if the caller leaves.
    let started = tokio::task::spawn_blocking(move || {
        let started = start();
        if let Err(error) = &started {
            *failed = Some((Instant::now(), error.to_string()));
        }
        started
    });
    started.await.map_err(io::Error::other)?.map(Some)
}

/// Waits until `up` says so. Says no if the turn is to end first, or after `time`.
fn wait_up(turn: &Turn, time: Duration, up: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + time;
    while !up() {
        if turn.wait(Duration::from_millis(20)) || Instant::now() > deadline {
            return false;
        }
    }
    true
}

/// Whether it takes connections. A socket whose queue is full holds a connect that blocks for
/// ever, so this one does not block.
fn answers(shared: &Path) -> io::Result<()> {
    let file = socket(shared)?;
    let flags = SocketFlags::NONBLOCK | SocketFlags::CLOEXEC;
    let own = socket_with(AddressFamily::UNIX, SocketType::STREAM, flags, None)?;
    rustix::net::connect(&own, &SocketAddrUnix::new(at(&file))?)?;
    Ok(())
}

/// One that runs, for the thread that ends it.
struct Watched {
    whose: Whose,
    one: Arc<One>,
    turn: Arc<Turn>,
    disk: Disk,
    said: Arc<Mutex<VecDeque<String>>>,
    launch: Launch,
    /// Shut only when nothing is behind it any more.
    gate: Arc<Open>,
    /// Of all builders.
    closing: Arc<AtomicBool>,
}

impl Watched {
    fn watch(mut self, exit: &Receiver<Exit>) {
        let trouble = until_over(
            &self.turn,
            || match self.disk.look(&|| self.turn.is_ending()) {
                Ok(None) => {
                    if self.disk.measured {
                        self.one.seen().size = Some(self.disk.about);
                    }
                    None
                }
                Ok(Some(why)) => Some(why),
                Err(error) => Some(format!("its files: {error}")),
            },
            || {
                if let Ok(exit) = exit.try_recv() {
                    let said = self.said.lock().expect("never poisoned");
                    let said: Vec<_> = said.iter().map(String::as_str).collect();
                    return Some(format!("it ended, {exit}:\n{}", said.join("\n")));
                }
                match self.gate.connections() {
                    Ok(..=CONNECTIONS) => None,
                    Ok(_) => Some(format!("it had more than {CONNECTIONS} connections")),
                    Err(error) => Some(format!("its connections: {error}")),
                }
            },
        );
        self.turn.ending(trouble.clone());
        let cleared = machine::clear_at(&self.launch.cgroup, &self.launch.name);
        if let Err(error) = &cleared {
            log!("builder {}: {error}", self.whose);
        }
        // Until it was added up once, what was known before is the better guess.
        let mut size = match self.disk.measured {
            true => Some(self.disk.about),
            false => self.one.seen().size,
        };
        if self.disk.full {
            // What it was building goes with its cache: BuildKit had its chance to make room.
            if let Err(error) = throw_away(&self.launch.root) {
                log!("builder {}: {error}", self.whose);
            }
            size = Some(0);
        }
        match &trouble {
            Some(trouble) => log!("builder {}: {trouble}", self.whose),
            None => log!("builder {}: down", self.whose),
        }
        let stays = match cleared {
            Ok(()) => {
                drop(self.gate);
                None
            }
            // Something may still be behind it.
            Err(_) => Some(self.gate),
        };
        // About as big: whoever looks has it added up, so that the end does not wait for that.
        *self.one.seen() = Seen {
            runs: false,
            size,
            counted: false,
            trouble,
        };
        // Nobody waits for what does not go: that is tried on the side.
        self.turn.ended();
        if let Some(gate) = stays {
            let (one, turn, closing, launch) = (self.one, self.turn, self.closing, self.launch);
            std::thread::spawn(move || {
                let clear = || machine::clear_at(&launch.cgroup, &launch.name);
                clear_later(&one, &turn, &closing, AGAIN, clear);
                drop(gate);
            });
        }
    }
}

/// Clears away what did not go when `turn` ended, trying until it works: not once a newer run is
/// there, which has cleared it before it began, and not while hideCore stops.
fn clear_later(
    one: &One,
    turn: &Arc<Turn>,
    closing: &AtomicBool,
    every: Duration,
    clear: impl Fn() -> io::Result<()>,
) {
    loop {
        std::thread::sleep(every);
        // Held while it clears, so that none starts in the middle of that.
        let run = one.run();
        let newer = run.as_ref();
        let newer = newer.is_some_and(|running| !Arc::ptr_eq(&running.turn, turn));
        if newer || closing.load(Ordering::SeqCst) || clear().is_ok() {
            return;
        }
    }
}

/// Waits until a turn is to end, and says why if it ends by itself. `look` looks at the disk, on a
/// thread of its own, since adding up a big folder takes long, and it is over when this returns.
/// `check` looks at all else, which must not wait for that.
fn until_over(
    turn: &Turn,
    mut look: impl FnMut() -> Option<String> + Send,
    mut check: impl FnMut() -> Option<String>,
) -> Option<String> {
    std::thread::scope(|scope| {
        let looking = scope.spawn(move || {
            loop {
                if let Some(why) = look() {
                    return Some(why);
                }
                if turn.wait(LOOK) {
                    return None;
                }
            }
        });
        let trouble = loop {
            if turn.wait(LOOK) || turn.end_if_rested() || looking.is_finished() {
                break None;
            }
            if let Some(why) = check() {
                break Some(why);
            }
        };
        // It gives up what it adds up.
        turn.ask();
        let found = looking.join();
        let found = found.unwrap_or_else(|_| Some("its files could not be looked at".to_owned()));
        trouble.or(found)
    })
}

/// What a builder takes of the disk. Its folder has no limit that the kernel would hold: that takes
/// rights over the whole file system. So this looks at what is free, which costs nothing, and
/// adds the folder up when it may have become too big by that, and now and then.
struct Disk {
    root: PathBuf,
    /// Where the processes are whose deleted files still take room.
    cgroup: PathBuf,
    limit: Arc<AtomicU64>,
    most_files: u64,
    most_names: usize,
    most_open: usize,
    /// What was free at the first look.
    start: Option<u64>,
    /// When it was last added up.
    size: u64,
    /// Whether it was, ever.
    measured: bool,
    /// With all that the disk lost since: more than it has, as others write there too.
    about: u64,
    free: u64,
    /// Not before: adding up a big folder takes a while.
    next: Instant,
    /// Then in any case: what others delete hides what it writes.
    again: Instant,
    full: bool,
}

impl Disk {
    /// How long the folder is at most not added up, unless that takes long.
    const AGAIN: Duration = Duration::from_secs(60);

    fn new(root: PathBuf, cgroup: PathBuf, limit: Arc<AtomicU64>) -> Self {
        Self {
            root,
            cgroup,
            limit,
            most_files: MOST_FILES,
            most_names: MOST_NAMES,
            most_open: MOST_OPEN,
            start: None,
            size: 0,
            measured: false,
            about: 0,
            free: 0,
            next: Instant::now(),
            again: Instant::now(),
            full: false,
        }
    }

    fn limit(&self) -> u64 {
        self.limit.load(Ordering::SeqCst)
    }

    /// Takes note of what is free, and says whether the folder is to be added up.
    fn note(&mut self, free: u64, now: Instant) -> bool {
        // What comes free may be another's: it takes nothing off.
        self.about += self.free.saturating_sub(free);
        self.free = free;
        self.start.get_or_insert(free);
        now >= self.again || (self.about > self.limit() && now >= self.next)
    }

    /// Why the builder has to end, if it has to. Adding up is given up once `ending` says so.
    fn look(&mut self, ending: &dyn Fn() -> bool) -> io::Result<Option<String>> {
        let stat = statvfs(&self.root)?;
        let free = stat.f_bavail * stat.f_frsize;
        if let Some(why) = no_room(free, stat.f_files, stat.f_favail) {
            return Ok(Some(self.full(why)));
        }
        let begin = Instant::now();
        if !self.note(free, begin) {
            return Ok(None);
        }
        // Why it was given up: to end (`None`), or because it is full.
        let given_up = Cell::new(None);
        let (entries, clock) = (Cell::new(0_u64), Cell::new(begin));
        // A big folder takes long, and the disk is looked at meanwhile.
        let look_around = || {
            if clock.get().elapsed() < LOOK {
                return false;
            }
            clock.set(Instant::now());
            let why = if ending() {
                Some(None)
            } else {
                let stat = statvfs(&self.root).ok();
                let why = stat.and_then(|stat| {
                    no_room(stat.f_bavail * stat.f_frsize, stat.f_files, stat.f_favail)
                });
                why.map(Some)
            };
            given_up.set(why);
            why.is_some()
        };
        // Asked for each entry.
        let stop = || {
            entries.set(entries.get() + 1);
            if entries.get() > self.most_files {
                given_up.set(Some(Some("it has more than 2 million files")));
                return true;
            }
            entries.get().is_multiple_of(256) && look_around()
        };
        let amount = copy::measure_within(&self.root, self.most_names, &stop);
        match given_up.get() {
            Some(Some(why)) => return Ok(Some(self.full(why))),
            Some(None) => return Ok(None),
            None => {}
        }
        if amount.as_ref().is_err_and(copy::is_too_many) {
            return Ok(Some(self.full("it has too many files")));
        }
        let size = amount?.bytes;
        let processes = processes(&self.cgroup);
        let gone = held(&processes, &self.root, self.most_open, &look_around)?;
        match given_up.get() {
            Some(Some(why)) => return Ok(Some(self.full(why))),
            Some(None) => return Ok(None),
            None => {}
        }
        // What they hold comes free with them: its folder stays.
        let Some(gone) = gone else {
            return Ok(Some("it has too many files open".to_owned()));
        };
        let lost = self.start.unwrap_or(free).saturating_sub(free);
        self.size = size + gone.bytes(lost);
        self.about = self.size;
        self.measured = true;
        let took = begin.elapsed();
        self.next = Instant::now() + 4 * took;
        self.again = Instant::now() + Self::AGAIN.max(20 * took);
        if self.size <= self.limit() {
            return Ok(None);
        }
        let gigabytes = self.limit() / 1_000_000_000;
        Ok(Some(self.full(&format!(
            "it took more than its {gigabytes} GB of the disk"
        ))))
    }

    fn full(&mut self, why: &str) -> String {
        self.full = true;
        why.to_owned()
    }
}

/// Why the disk has no room left, if it has none: by its free bytes, and its files with those
/// that are free. Some file systems count no files.
fn no_room(free: u64, files: u64, free_files: u64) -> Option<&'static str> {
    if free < LEFT {
        Some("the disk is full")
    } else if files > 0 && free_files < files / 20 {
        Some("the disk has no room for more files")
    } else {
        None
    }
}

/// The processes of a cgroup and of those below it. What vanishes meanwhile, or does not say
/// (a threaded one, whose processes the one above has), is passed over.
fn processes(cgroup: &Path) -> Vec<u32> {
    let mut all = Vec::new();
    let mut groups = vec![(cgroup.to_owned(), 0)];
    while let Some((group, depth)) = groups.pop() {
        if let Ok(text) = fs::read_to_string(group.join("cgroup.procs")) {
            all.extend(text.lines().filter_map(|line| line.parse::<u32>().ok()));
        }
        let Ok(entries) = fs::read_dir(group) else {
            continue;
        };
        for entry in entries.flatten() {
            if depth < DEPTH && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                groups.push((entry.path(), depth + 1));
            }
        }
    }
    all
}

/// Writes a cgroup's file, if it has it: not every kernel or service manager gives all.
fn set_if_there(file: &Path, value: &str) -> io::Result<()> {
    match fs::OpenOptions::new().write(true).open(file) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        file => file?.write_all(value.as_bytes()),
    }
}

/// The limits for all builders together. They are the last ones that were given.
fn limit(limits: Limits) -> io::Result<()> {
    let cgroup = Path::new(CGROUPS);
    fs::create_dir_all(cgroup)?;
    delegate_controllers(cgroup)?;
    fs::write(cgroup.join("memory.max"), limits.memory.to_string())
        .map_err(|error| io::Error::other(format!("no limit for a builder's memory: {error}")))?;
    let processors = format!("{} 100000", u64::from(limits.processors.max(1)) * 100_000);
    let processes = PROCESSES.to_string();
    for (file, value) in [
        ("cpu.max", processors.as_str()),
        // The computer's own user comes first.
        ("cpu.weight", "50"),
        ("memory.swap.max", "0"),
        ("pids.max", &processes),
    ] {
        set_if_there(&cgroup.join(file), value)?;
    }
    Ok(())
}

/// Files of a builder's, by their places in there. It cannot change them.
fn files(limits: Limits) -> io::Result<[(&'static str, String); 4]> {
    const CERTIFICATES: &str = "/etc/ssl/certs/ca-certificates.crt";
    let mut certificates = fs::read_to_string(in_base(CERTIFICATES))?;
    // The computer's, for a network that puts its own in the place of all others.
    match fs::read_to_string(Path::new(TRUST).join("given.pem")) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        given => certificates += &format!("\n{}", given.unwrap_or_default()),
    }
    let settings = format!(
        "root = \"/var/lib/buildkit\"\n\
         [grpc]\n\
         address = [\"unix:///run/hidecore/agent/{SOCKET}\"]\n\
         [history]\n\
         maxEntries = 0\n\
         [cdi]\n\
         disabled = true\n\
         [worker.containerd]\n\
         enabled = false\n\
         [worker.oci]\n\
         enabled = true\n\
         binary = \"runc\"\n\
         networkMode = \"bridge\"\n\
         gc = true\n\
         reservedSpace = 0\n\
         maxUsedSpace = {}\n\
         minFreeSpace = {}\n",
        limits.disk / 10 * 7,
        LEFT * 2,
    );
    Ok([
        ("/etc/passwd", "root:x:0:0:root:/root:/bin/sh\n".to_owned()),
        ("/etc/group", "root:x:0:\n".to_owned()),
        (CERTIFICATES, certificates),
        ("/etc/buildkit/buildkitd.toml", settings),
    ])
}

fn name_of(file: &str) -> &str {
    file.rsplit('/').next().unwrap_or(file)
}

/// Where something of the engine's own system is.
fn in_base(path: &str) -> PathBuf {
    Path::new(BASE).join(path.trim_start_matches('/'))
}

fn chown(path: &Path, owner: u32) -> io::Result<()> {
    std::os::unix::fs::chown(path, Some(owner), Some(owner))
}

/// The socket in a folder that a builder writes in. It may have put anything there, also a link to a
/// socket of ours: so this is that very file, and nothing it leads to.
fn socket(shared: &Path) -> io::Result<rustix::fd::OwnedFd> {
    let flags = OFlags::PATH | OFlags::NOFOLLOW;
    let file = Root::at(shared)?.open(SOCKET, flags, Mode::empty())?;
    if FileType::from_raw_mode(fstat(&file)?.st_mode) == FileType::Socket {
        Ok(file)
    } else {
        Err(io::Error::other("what is there is no socket"))
    }
}

/// A path to what is open.
fn at(file: &impl AsRawFd) -> String {
    format!("/proc/self/fd/{}", file.as_raw_fd())
}

/// A connection to the builder whose socket is in this folder.
pub async fn dial(shared: &Path) -> io::Result<UnixStream> {
    let socket = socket(shared)?;
    UnixStream::connect(at(&socket)).await
}

/// Reads what it says, and keeps the end of it. Nobody else sees it: what is built is the other
/// computer's own.
fn keep_last(output: impl io::Read, last: &Mutex<VecDeque<String>>) {
    const LINES: usize = 12;
    const LONGEST: u64 = 4096;
    let mut output = BufReader::new(output);
    let mut line = Vec::new();
    while let Ok(1..) = io::Read::take(&mut output, LONGEST).read_until(b'\n', &mut line) {
        let mut last = last.lock().expect("never poisoned");
        if last.len() == LINES {
            last.pop_front();
        }
        // Somebody may read it at a terminal.
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end().chars().filter(|one| !one.is_control());
        last.push_back(text.collect());
        line.clear();
    }
}

/// Adds up the files of one that does not run, for the next time that somebody looks. Given up
/// when it runs again or is told to end, and when all are.
fn count(one: &Arc<One>, whose: &Whose, closing: &Arc<AtomicBool>) {
    let mut seen = one.seen();
    if seen.runs || std::mem::replace(&mut seen.counted, true) {
        return;
    }
    let (one, closing) = (one.clone(), closing.clone());
    let (root, count) = (place(whose).join("root"), one.count());
    std::thread::spawn(move || {
        let stop = || closing.load(Ordering::SeqCst) || one.count() != count || one.seen().runs;
        let amount = copy::measure_within(&root, MOST_NAMES, &stop);
        let mut seen = one.seen();
        // Under the lock, so that what a delete left is not written over.
        let given_up = closing.load(Ordering::SeqCst) || one.count() != count || seen.runs;
        match amount {
            _ if given_up => seen.counted = false,
            Ok(amount) => seen.size = Some(amount.bytes),
            Err(_) => {}
        }
    });
}

/// Takes a folder of ours out of the way at once, and deletes it in the background.
fn throw_away(path: &Path) -> io::Result<()> {
    let since = std::time::SystemTime::UNIX_EPOCH.elapsed();
    let since = since.unwrap_or_default().as_nanos();
    let away = folder().join(format!(".deleted-{since}"));
    match fs::rename(path, &away) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        moved => moved?,
    }
    remove_later(vec![away]);
    Ok(())
}

fn remove_later(folders: Vec<PathBuf>) {
    std::thread::spawn(move || {
        for folder in folders {
            if let Err(error) = remove_all(&folder) {
                log!("deleting {}: {error}", folder.display());
            }
        }
    });
}

/// Downloads BuildKit's image.
async fn pull(tell: &mut impl FnMut(Progress)) -> io::Result<Images> {
    agent::engine().await?;
    tell(step(0));
    let images = Images::of(&environment::engine()?);
    images
        .pull(IMAGE, |done, total| {
            // Docker hears of the parts one by one, and first of one that is next to nothing.
            const LEAST: u64 = 20_000_000;
            let total = if total < LEAST { 0 } else { total };
            tell(Progress::Bytes { done, total });
        })
        .await
        .map_err(|error| io::Error::other(format!("BuildKit could not be had: {error}")))?;
    Ok(images)
}

/// Takes BuildKit from its image.
async fn take(images: &Images, tell: &mut impl FnMut(Progress)) -> io::Result<()> {
    tell(step(1));
    let files = images.open(IMAGE).await?;
    let copied = match files.root.try_clone() {
        Ok(root) => tokio::task::spawn_blocking(move || unpack(&Root::of(root)))
            .await
            .map_err(io::Error::other),
        Err(error) => Err(error),
    };
    files.close().await;
    copied??;
    // It is here now.
    if let Err(error) = images.remove(IMAGE).await {
        log!("BuildKit: the image it came in: {error}");
    }
    Ok(())
}

fn step(index: usize) -> Progress {
    Progress::Step {
        text: STEPS[index].to_owned(),
    }
}

fn unpack(image: &Root) -> io::Result<()> {
    let programs = programs();
    // What broke off, and other versions.
    throw_away(&programs)?;
    let new = programs.join("new");
    fs::create_dir_all(&new)?;
    fs::set_permissions(folder(), fs::Permissions::from_mode(0o700))?;
    for program in PROGRAMS {
        let from = image.open(
            &format!("/usr/bin/{program}"),
            OFlags::RDONLY,
            Mode::empty(),
        )?;
        let to = new.join(program);
        io::copy(&mut fs::File::from(from), &mut fs::File::create(&to)?)?;
        fs::set_permissions(&to, fs::Permissions::from_mode(0o755))?;
    }
    syncfs(fs::File::open(&new)?.as_fd())?;
    fs::rename(&new, programs.join(VERSION))?;
    fs::File::open(&programs)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_others_delete_does_not_hide_what_it_writes() {
        let mut disk = disk(Path::new(""), 100);
        let begin = Instant::now();
        assert!(disk.note(1000, begin), "nobody looked yet");
        disk.again = begin + Duration::from_secs(60);
        // 60 written, 500 deleted by another, 60 written.
        assert!(!disk.note(940, begin));
        assert!(!disk.note(1440, begin));
        assert!(disk.note(1380, begin));
        // It was just added up, which took a while.
        disk.next = begin + Duration::from_secs(5);
        assert!(!disk.note(1300, begin));
        assert!(disk.note(1300, disk.next));
        disk.about = 0;
        assert!(!disk.note(1300, disk.next));
        assert!(disk.note(1300, disk.again));
    }

    fn disk(root: &Path, limit: u64) -> Disk {
        let limit = Arc::new(AtomicU64::new(limit));
        Disk::new(root.to_owned(), root.join("no-cgroup"), limit)
    }

    const ON: &dyn Fn() -> bool = &|| false;

    #[test]
    fn a_folder_that_is_too_big_ends_it() {
        let folder = tempfile::tempdir().unwrap();
        let mut disk = disk(folder.path(), 2_000_000_000);
        if disk.look(ON).unwrap().is_some() {
            eprintln!("skipped: this disk is almost full");
            return;
        }
        fs::write(folder.path().join("big"), vec![1; 1 << 20]).unwrap();
        // A limit that is set while it runs counts at the next look.
        disk.limit.store(1 << 19, Ordering::SeqCst);
        disk.about = 1 << 20;
        disk.next = Instant::now();
        let why = disk.look(ON).unwrap().unwrap();
        assert!(why.starts_with("it took more than its"), "{why}");
        assert!(disk.full);
    }

    #[test]
    fn too_many_files_end_it() {
        let folder = tempfile::tempdir().unwrap();
        for file in 0..5 {
            fs::write(folder.path().join(file.to_string()), "").unwrap();
        }
        let mut disk = disk(folder.path(), 2_000_000_000);
        disk.most_files = 4;
        let why = disk.look(ON).unwrap().unwrap();
        if why == "the disk is full" {
            eprintln!("skipped: {why}");
            return;
        }
        assert_eq!(why, "it has more than 2 million files");
        assert!(disk.full);
    }

    #[test]
    fn names_that_would_take_too_much_memory_end_it() {
        let folder = tempfile::tempdir().unwrap();
        for number in 0..20 {
            fs::create_dir(folder.path().join(number.to_string())).unwrap();
        }
        let mut disk = disk(folder.path(), 2_000_000_000);
        disk.most_names = 40;
        let why = disk.look(ON).unwrap().unwrap();
        if why == "the disk is full" {
            eprintln!("skipped: {why}");
            return;
        }
        assert_eq!(why, "it has too many files");
        assert!(disk.full);
    }

    #[test]
    fn a_disk_without_room_for_bytes_or_files() {
        assert_eq!(no_room(LEFT - 1, 100, 100), Some("the disk is full"));
        assert_eq!(no_room(LEFT, 100, 5), None);
        let why = "the disk has no room for more files";
        assert_eq!(no_room(LEFT, 100, 4), Some(why));
        assert_eq!(no_room(LEFT, 0, 0), None);
    }

    #[test]
    fn too_much_that_is_open_ends_it_and_keeps_its_cache() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(
            folder.path().join("cgroup.procs"),
            format!("{}\n", std::process::id()),
        )
        .unwrap();
        let mut disk = disk(folder.path(), 2_000_000_000);
        disk.cgroup = folder.path().to_owned();
        disk.most_open = 3;
        let why = disk.look(ON).unwrap().unwrap();
        if why == "the disk is full" {
            eprintln!("skipped: {why}");
            return;
        }
        assert_eq!(why, "it has too many files open");
        assert!(!disk.full);
    }

    #[test]
    fn processes_of_all_cgroups_below() {
        let folder = tempfile::tempdir().unwrap();
        let below = folder.path().join("a/b");
        fs::create_dir_all(&below).unwrap();
        fs::write(folder.path().join("cgroup.procs"), "1\n2\n").unwrap();
        fs::write(below.join("cgroup.procs"), "3\n").unwrap();
        assert_eq!(processes(folder.path()), [1, 2, 3]);
    }

    #[test]
    fn a_turn_that_ends_takes_no_more() {
        let turn = Turn::new();
        let first = turn.begin().unwrap();
        turn.state().last -= RESTS * 2;
        assert!(!turn.end_if_rested(), "it is in use");
        drop(first);
        assert!(!turn.end_if_rested(), "it was in use just now");
        turn.state().last -= RESTS * 2;
        assert!(turn.end_if_rested());
        assert!(turn.begin().is_none());
        let waiting = turn.clone();
        let waiting = std::thread::spawn(move || waiting.until_ended());
        turn.ended();
        waiting.join().unwrap();
    }

    #[test]
    fn the_rest_is_looked_at_while_the_disk_is() {
        // Adding up that takes for ever, and ends only when the turn does.
        let adding = |turn: &Turn, over: &AtomicBool| {
            while !turn.is_ending() {
                std::thread::sleep(Duration::from_millis(5));
            }
            over.store(true, Ordering::SeqCst);
            None
        };
        // Something else ends it.
        let (turn, over) = (Turn::new(), AtomicBool::new(false));
        let why = until_over(&turn, || adding(&turn, &over), || Some("ended".to_owned()));
        assert_eq!(why.as_deref(), Some("ended"));
        assert!(over.load(Ordering::SeqCst));
        // It is asked to end.
        let (turn, over) = (Turn::new(), AtomicBool::new(false));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(LOOK * 2);
                turn.ask();
            });
            let why = until_over(&turn, || adding(&turn, &over), || None);
            assert_eq!(why, None);
        });
        assert!(over.load(Ordering::SeqCst));
        // The disk ends it.
        let why = until_over(&Turn::new(), || Some("full".to_owned()), || None);
        assert_eq!(why.as_deref(), Some("full"));
    }

    #[tokio::test]
    async fn all_that_wait_for_a_start_that_fails_get_its_failure() {
        let one = Arc::new(One::default());
        let (waiting, starts) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let callers: Vec<_> = (0..100)
            .map(|_| {
                let (one, waiting, starts) = (one.clone(), waiting.clone(), starts.clone());
                tokio::spawn(async move {
                    waiting.fetch_add(1, Ordering::SeqCst);
                    let all = waiting.clone();
                    let start = move || {
                        starts.fetch_add(1, Ordering::SeqCst);
                        while all.load(Ordering::SeqCst) < 100 {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err::<(), _>(io::Error::other("no"))
                    };
                    in_turn(&one, std::future::pending(), start).await
                })
            })
            .collect();
        for caller in callers {
            let failed = caller.await.unwrap().unwrap_err();
            assert_eq!(failed.to_string(), "no");
        }
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        // Who comes later tries again.
        let later = in_turn(&one, std::future::pending(), || Ok(7)).await;
        assert_eq!(later.unwrap(), Some(7));
    }

    #[tokio::test]
    async fn a_caller_that_is_gone_starts_nothing() {
        let one = Arc::new(One::default());
        let never = || -> io::Result<()> { panic!("started") };
        // Gone before it asked, with nobody before it.
        let none = in_turn(&one, std::future::ready(()), never).await;
        assert_eq!(none.unwrap(), None);

        // Gone while another's start goes on.
        let (ends, end) = std::sync::mpsc::channel::<()>();
        let first = one.clone();
        let first = tokio::spawn(async move {
            let start = move || {
                let _ = end.recv();
                Ok(())
            };
            in_turn(&first, std::future::pending(), start).await
        });
        while one.asking.try_lock().is_ok() {
            tokio::task::yield_now().await;
        }
        let soon = tokio::time::sleep(Duration::from_millis(20));
        assert_eq!(in_turn(&one, soon, never).await.unwrap(), None);
        // The thread keeps the turn, also when its own caller is not there any more.
        first.abort();
        let _ = first.await;
        assert!(one.asking.try_lock().is_err());
        ends.send(()).unwrap();
        let next = in_turn(&one, std::future::pending(), || Ok(())).await;
        assert_eq!(next.unwrap(), Some(()));
    }

    #[test]
    fn a_damaged_file_of_a_builder_is_named() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("builder.json");
        assert_eq!(number_in(&file).unwrap(), None);
        fs::write(&file, r#"{"number":7}"#).unwrap();
        assert_eq!(number_in(&file).unwrap(), Some(7));
        for damaged in ["", "{", r#"{"number":-1}"#] {
            fs::write(&file, damaged).unwrap();
            let why = number_in(&file).unwrap_err().to_string();
            assert!(why.starts_with(&format!("{}: ", file.display())), "{why}");
        }
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        let why = number_in(&file).unwrap_err().to_string();
        assert!(why.starts_with(&format!("{}: ", file.display())), "{why}");
    }

    #[test]
    fn what_does_not_go_is_tried_again_until_a_newer_run_or_the_end() {
        let (one, turn) = (One::default(), Turn::new());
        let closing = AtomicBool::new(false);
        let tries = Cell::new(0);
        let run_of = |turn: &Arc<Turn>| {
            Some(Running {
                gate: Weak::new(),
                reach: Reach {
                    private_networks: false,
                    refused: Vec::new(),
                },
                shared: PathBuf::new(),
                limit: Arc::default(),
                turn: turn.clone(),
            })
        };
        let soon = Duration::from_millis(1);
        // Until it works, also while the run that ended is still noted.
        *one.run() = run_of(&turn);
        let third = || {
            tries.set(tries.get() + 1);
            assert!(one.run.try_lock().is_err(), "nobody starts meanwhile");
            if tries.get() < 3 {
                Err(io::Error::other("busy"))
            } else {
                Ok(())
            }
        };
        clear_later(&one, &turn, &closing, soon, third);
        assert_eq!(tries.replace(0), 3);
        // A newer one, or hideCore's end.
        let busy = || -> io::Result<()> {
            tries.set(tries.get() + 1);
            Err(io::Error::other("busy"))
        };
        *one.run() = run_of(&Turn::new());
        clear_later(&one, &turn, &closing, soon, busy);
        assert_eq!(tries.get(), 0);
        *one.run() = None;
        clear_later(&one, &turn, &closing, soon, || {
            closing.store(true, Ordering::SeqCst);
            busy()
        });
        assert_eq!(tries.get(), 1);
    }

    #[test]
    fn a_stop_reaches_one_that_starts() {
        let one = Arc::new(One::default());
        let (starts, started) = std::sync::mpsc::channel();
        let starting = one.clone();
        let starting = std::thread::spawn(move || {
            let _run = starting.run();
            let turn = Turn::new();
            *starting.turn() = Some(turn.clone());
            starts.send(()).unwrap();
            let up = wait_up(&turn, UP, || false);
            turn.ended();
            up
        });
        started.recv().unwrap();
        let count = one.count();
        drop(one.halt());
        assert!(!starting.join().unwrap());
        assert!(one.unless_stopped(count).is_err());
        assert!(one.unless_stopped(one.count()).is_ok());
    }

    #[test]
    fn none_is_had_while_all_stop() {
        let builders = Builders::default();
        builders.stop_all();
        let whose = Whose::try_from("0".repeat(32)).unwrap();
        let limits = Limits {
            memory: 1,
            processors: 1,
            disk: 1,
        };
        let reach = Reach {
            private_networks: false,
            refused: Vec::new(),
        };
        let error = builders.connect(&whose, limits, &reach).err().unwrap();
        assert_eq!(error.to_string(), "hideCore is stopping");
    }

    #[test]
    fn a_full_queue_does_not_hold_it() {
        let folder = tempfile::tempdir().unwrap();
        let address = SocketAddrUnix::new(folder.path().join(SOCKET)).unwrap();
        let stream = || {
            socket_with(
                AddressFamily::UNIX,
                SocketType::STREAM,
                SocketFlags::NONBLOCK,
                None,
            )
        };
        let listener = stream().unwrap();
        rustix::net::bind(&listener, &address).unwrap();
        rustix::net::listen(&listener, 0).unwrap();
        let mut waiting = Vec::new();
        while waiting.len() < 8 {
            let one = stream().unwrap();
            if rustix::net::connect(&one, &address).is_err() {
                break;
            }
            waiting.push(one);
        }
        assert!(waiting.len() < 8, "the queue did not fill");
        assert!(answers(folder.path()).is_err());
    }

    #[test]
    fn only_building_is_let_through() {
        let that = Turn::new().begin().unwrap();
        let passes = |path: &str| matches!(that.judge(path), Verdict::Pass);
        assert!(passes("/moby.buildkit.v1.Control/Solve"));
        for path in [
            "/moby.buildkit.v1.Control/DiskUsage",
            "/moby.buildkit.v1.Control/Prune",
            "/moby.buildkit.v1.Control/ListenBuildHistory",
            "/moby.buildkit.v1.Control/UpdateBuildHistory",
            "/moby.buildkit.v1.frontend.LLBBridge/NewContainer",
            "/moby.buildkit.v1.frontend.LLBBridge/ExecProcess",
            "/moby.buildkit.v1.Control/Solve/",
            "//moby.buildkit.v1.Control/Solve",
            "/moby.buildkit.v1.Control/solve",
            "/containerd.services.content.v1.Content/Delete",
            "/grpc.reflection.v1.ServerReflection/ServerReflectionInfo",
            "",
        ] {
            assert!(!passes(path), "{path}");
        }
        assert!(that.gone().ends_with("it was stopped"));
        that.turn.ending(Some("the disk is full".to_owned()));
        assert!(that.gone().ends_with("the disk is full"));
    }

    #[test]
    fn its_socket_is_no_way_to_another() {
        let folder = tempfile::tempdir().unwrap();
        let ours = folder.path().join("ours.sock");
        let _ours = std::os::unix::net::UnixListener::bind(&ours).unwrap();
        let shared = folder.path().join("shared");
        fs::create_dir(&shared).unwrap();
        assert!(socket(&shared).is_err());
        let there = shared.join(SOCKET);
        std::os::unix::fs::symlink(&ours, &there).unwrap();
        assert!(socket(&shared).is_err());
        fs::remove_file(&there).unwrap();
        fs::write(&there, "").unwrap();
        assert!(socket(&shared).is_err());
        fs::remove_file(&there).unwrap();
        let _its = std::os::unix::net::UnixListener::bind(&there).unwrap();
        let socket = socket(&shared).unwrap();
        std::os::unix::net::UnixStream::connect(at(&socket)).unwrap();
    }

    #[test]
    fn what_it_says_is_kept_short_and_plain() {
        let last = Mutex::default();
        let mut said = String::new();
        for line in 0..20 {
            said += &format!("\u{1b}[31mline {line}\n");
        }
        said += &"x".repeat(10_000);
        keep_last(said.as_bytes(), &last);
        let last = last.into_inner().unwrap();
        assert_eq!(last.len(), 12);
        assert_eq!(last[0], "[31mline 11");
        assert!(last.iter().all(|line| line.len() <= 4096));
    }
}
