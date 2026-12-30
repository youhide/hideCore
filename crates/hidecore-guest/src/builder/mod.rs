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

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use hidecore_core::builder::{Builder, Builders as All, Limits, Reach, Whose};
use hidecore_core::machine::Progress;
use hidecore_core::subids;
use hidecore_grpc::gate::{Keeper, Verdict};
use hidecore_guest::copy;
use hidecore_guest::ids::{self, Ids};
use hidecore_guest::images::Images;
use hidecore_guest::root::Root;
use rustix::fs::{FileType, Mode, OFlags, fstat, statvfs, syncfs};
use serde::{Deserialize, Serialize};
use tokio::net::UnixStream;

use crate::init::{BASE, DATA, TRUST, boxed, delegate_controllers};
use crate::machine::launch::Launch;
use crate::machine::net::Way;
use crate::machine::{self, Machines, STATE, TAKING};
use crate::reaper::reaper;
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

/// What a builder leaves free on the disk in any case.
const LEFT: u64 = 2 << 30;

/// More than any build has at once, and less than would be in the computer's way.
const PROCESSES: u32 = 16_384;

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
}

/// The builder of one computer.
#[derive(Default)]
struct One {
    run: Mutex<Option<Running>>,
    /// Changed after `run`, and read without waiting for one that starts.
    seen: Mutex<Seen>,
}

#[derive(Clone, Default)]
struct Seen {
    runs: bool,
    size: Option<u64>,
    /// Its files are being added up, for one that did not run yet.
    counted: bool,
    /// Why the last one was ended, if it was not for want of work.
    trouble: Option<String>,
}

impl One {
    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().expect("never poisoned")
    }
}

struct Running {
    gate: Arc<Open>,
    reach: Reach,
    /// The folder that its socket is in.
    shared: PathBuf,
    uses: Arc<Uses>,
    /// Told when it is to end, and why.
    stop: Arc<Stop>,
}

/// How many connections it has, and since when it has none.
#[derive(Default)]
struct Uses(Mutex<(usize, Option<Instant>)>);

/// One of them.
pub struct Use {
    uses: Arc<Uses>,
    stop: Arc<Stop>,
}

impl Running {
    fn begin(&self) -> Use {
        self.uses.0.lock().expect("never poisoned").0 += 1;
        Use {
            uses: self.uses.clone(),
            stop: self.stop.clone(),
        }
    }
}

impl Uses {
    fn rested(&self) -> bool {
        let (uses, last) = *self.0.lock().expect("never poisoned");
        uses == 0 && last.is_some_and(|last| last.elapsed() > RESTS)
    }
}

impl Drop for Use {
    fn drop(&mut self) {
        let mut uses = self.uses.0.lock().expect("never poisoned");
        uses.0 -= 1;
        uses.1 = Some(Instant::now());
    }
}

#[derive(Default)]
struct Stop {
    state: Mutex<Stopping>,
    changed: Condvar,
}

#[derive(Default)]
struct Stopping {
    asked: bool,
    ended: bool,
    /// Why it ended by itself, for those whose calls end with it.
    trouble: Option<String>,
}

impl Stop {
    fn state(&self) -> MutexGuard<'_, Stopping> {
        self.state.lock().expect("never poisoned")
    }

    fn ended(&self) {
        self.state().ended = true;
        self.changed.notify_all();
    }

    /// Waits for a while, or until it is to stop.
    fn wait(&self, time: Duration) -> bool {
        let state = self.state();
        let wait = |state: &mut Stopping| !state.asked && !state.ended;
        let (state, _) = self
            .changed
            .wait_timeout_while(state, time, wait)
            .expect("never poisoned");
        state.asked || state.ended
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
        let trouble = self.stop.state().trouble.clone();
        let why = trouble.unwrap_or_else(|| "it was stopped".to_owned());
        format!("BuildKit ended on the other computer: {why}")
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
    match fs::read(place(whose).join("builder.json")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        text => {
            let file: File = serde_json::from_slice(&text?).map_err(io::Error::other)?;
            Ok(Some(file.number))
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

    /// Clears away what an earlier run left half deleted, and what it left running.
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
            count(&one, &whose);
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
        tokio::select! {
            got = get(&mut tell) => got,
            () = gone => Err(io::Error::other("given up")),
        }
    }

    /// Has one run, and says where its socket is. It waits, on a thread that may.
    pub fn connect(
        &self,
        whose: &Whose,
        limits: Limits,
        reach: &Reach,
    ) -> io::Result<(PathBuf, Use)> {
        limit(limits)?;
        let one = self.one(whose);
        let mut run = one.run.lock().expect("never poisoned");
        if let Some(running) = &mut *run
            && !running.stop.wait(Duration::ZERO)
        {
            if running.reach != *reach {
                running.gate.allow(reach)?;
                running.reach = reach.clone();
            }
            return Ok((running.shared.clone(), running.begin()));
        }
        if let Some(running) = run.take() {
            running.stop.until_ended();
        }
        let begin = Instant::now();
        let running = self.start(whose, &one, limits, reach)?;
        let answer = (running.shared.clone(), running.begin());
        *run = Some(running);
        log!("builder {whose}: up in {} ms", begin.elapsed().as_millis());
        Ok(answer)
    }

    fn start(
        &self,
        whose: &Whose,
        one: &Arc<One>,
        limits: Limits,
        reach: &Reach,
    ) -> io::Result<Running> {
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
            name: name.clone(),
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

        let mut command = machine::launcher(&file);
        let mut spawned = reaper().spawn(command.stderr(Stdio::piped()))?;
        let said = Arc::new(Mutex::new(VecDeque::new()));
        let output = spawned.stderr.take().expect("a pipe");
        let keep = said.clone();
        std::thread::spawn(move || keep_last(output, &keep));

        let running = Running {
            gate: gate.clone(),
            reach: reach.clone(),
            shared: shared.clone(),
            uses: Arc::default(),
            stop: Arc::default(),
        };
        let watched = Watched {
            whose: whose.clone(),
            one: one.clone(),
            uses: running.uses.clone(),
            stop: running.stop.clone(),
            disk: Disk::new(root, limits.disk),
            said: said.clone(),
            launch,
            gate,
        };
        {
            let mut seen = one.seen();
            seen.runs = true;
            seen.trouble = None;
        }
        std::thread::spawn(move || watched.watch(&spawned.exit));

        let deadline = Instant::now() + UP;
        let answers = || {
            let socket = socket(&shared)?;
            std::os::unix::net::UnixStream::connect(at(&socket))
        };
        while answers().is_err() {
            if running.stop.wait(Duration::from_millis(20)) {
                running.stop.until_ended();
                let why = one.seen().trouble.clone().unwrap_or_default();
                return Err(io::Error::other(format!("BuildKit did not start: {why}")));
            }
            if Instant::now() > deadline {
                running.stop.now();
                return Err(io::Error::other(format!(
                    "BuildKit did not start within {} s",
                    UP.as_secs()
                )));
            }
        }
        Ok(running)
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
        let one = self.one(whose);
        let mut run = one.run.lock().expect("never poisoned");
        if let Some(running) = run.take() {
            running.stop.now();
        }
    }

    /// Ends all of them, for a VM that powers off.
    pub fn stop_all(&self) {
        let known: Vec<_> = {
            let known = self.known.lock().expect("never poisoned");
            known.keys().cloned().collect()
        };
        std::thread::scope(|scope| {
            for whose in &known {
                scope.spawn(|| self.stop(whose));
            }
        });
    }

    /// Ends one and deletes it. It is gone at once; its space comes back in the background.
    pub fn delete(&self, whose: &Whose) -> io::Result<()> {
        let one = self.one(whose);
        let mut run = one.run.lock().expect("never poisoned");
        if let Some(running) = run.take() {
            running.stop.now();
        }
        throw_away(&place(whose))?;
        *one.seen() = Seen::default();
        self.known.lock().expect("never poisoned").remove(whose);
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

impl Stop {
    /// Has it stop, and waits until it has.
    fn now(&self) {
        self.state().asked = true;
        self.changed.notify_all();
        self.until_ended();
    }

    fn until_ended(&self) {
        let state = self.state();
        let ended = self.changed.wait_while(state, |state| !state.ended);
        drop(ended.expect("never poisoned"));
    }
}

/// One that runs, for the thread that ends it.
struct Watched {
    whose: Whose,
    one: Arc<One>,
    uses: Arc<Uses>,
    stop: Arc<Stop>,
    disk: Disk,
    said: Arc<Mutex<VecDeque<String>>>,
    launch: Launch,
    /// Shut only when nothing is behind it any more.
    gate: Arc<Open>,
}

impl Watched {
    fn watch(mut self, exit: &std::sync::mpsc::Receiver<crate::reaper::Exit>) {
        let trouble = loop {
            if self.stop.wait(LOOK) || self.uses.rested() {
                break None;
            }
            if let Ok(exit) = exit.try_recv() {
                let said = self.said.lock().expect("never poisoned");
                let said: Vec<_> = said.iter().map(String::as_str).collect();
                break Some(format!("it ended, {exit}:\n{}", said.join("\n")));
            }
            match self.disk.look() {
                Ok(None) => self.one.seen().size = Some(self.disk.about),
                Ok(Some(full)) => break Some(full),
                Err(error) => break Some(format!("its files: {error}")),
            }
        };
        self.stop.state().trouble.clone_from(&trouble);
        if let Err(error) = machine::clear_at(&self.launch.cgroup, &self.launch.name) {
            log!("builder {}: {error}", self.whose);
        }
        if self.disk.full {
            // What it was building goes with its cache: BuildKit had its chance to make room.
            if let Err(error) = throw_away(&self.launch.root) {
                log!("builder {}: {error}", self.whose);
            }
            self.disk.size = 0;
        } else {
            match copy::measure(&self.launch.root, &|| false) {
                Ok(amount) => self.disk.size = amount.bytes,
                Err(error) => log!("builder {}: its files: {error}", self.whose),
            }
        }
        match &trouble {
            Some(trouble) => log!("builder {}: {trouble}", self.whose),
            None => log!("builder {}: down", self.whose),
        }
        *self.one.seen() = Seen {
            runs: false,
            size: Some(self.disk.size),
            counted: true,
            trouble,
        };
        drop(self.gate);
        self.stop.ended();
    }
}

/// What a builder takes of the disk. Its folder has no limit that the kernel would hold: that takes
/// rights over the whole file system. So this looks at what is free, which costs nothing, and
/// adds the folder up when it may have become too big by that, and now and then.
struct Disk {
    root: PathBuf,
    limit: u64,
    /// When it was last added up.
    size: u64,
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

    fn new(root: PathBuf, limit: u64) -> Self {
        Self {
            root,
            limit,
            size: 0,
            about: 0,
            free: 0,
            next: Instant::now(),
            again: Instant::now(),
            full: false,
        }
    }

    /// Takes note of what is free, and says whether the folder is to be added up.
    fn note(&mut self, free: u64, now: Instant) -> bool {
        // What comes free may be another's: it takes nothing off.
        self.about += self.free.saturating_sub(free);
        self.free = free;
        now >= self.again || (self.about > self.limit && now >= self.next)
    }

    /// Why the builder has to end, if it has to.
    fn look(&mut self) -> io::Result<Option<String>> {
        let stat = statvfs(&self.root)?;
        let free = stat.f_bavail * stat.f_frsize;
        if free < LEFT {
            self.full = true;
            return Ok(Some("the disk is full".to_owned()));
        }
        let begin = Instant::now();
        if !self.note(free, begin) {
            return Ok(None);
        }
        self.size = copy::measure(&self.root, &|| false)?.bytes;
        self.about = self.size;
        let took = begin.elapsed();
        self.next = Instant::now() + 4 * took;
        self.again = Instant::now() + Self::AGAIN.max(20 * took);
        if self.size <= self.limit {
            return Ok(None);
        }
        self.full = true;
        Ok(Some(format!(
            "it took more than its {} GB of the disk",
            self.limit / 1_000_000_000
        )))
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
    for (file, value) in [
        ("cpu.max", processors.as_str()),
        // The computer's own user comes first.
        ("cpu.weight", "50"),
        ("memory.swap.max", "0"),
    ] {
        match fs::write(cgroup.join(file), value) {
            // Not every service manager hands these down.
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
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

/// Adds up the files of one that did not run yet, for the next time that somebody looks.
fn count(one: &Arc<One>, whose: &Whose) {
    let mut seen = one.seen();
    if seen.size.is_some() || std::mem::replace(&mut seen.counted, true) {
        return;
    }
    let (one, root) = (one.clone(), place(whose).join("root"));
    std::thread::spawn(move || {
        if let Ok(amount) = copy::measure(&root, &|| false) {
            // One that began meanwhile knows better.
            one.seen().size.get_or_insert(amount.bytes);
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
            if let Err(error) = fs::remove_dir_all(&folder) {
                log!("deleting {}: {error}", folder.display());
            }
        }
    });
}

/// Takes BuildKit from its image.
async fn get(tell: &mut impl FnMut(Progress)) -> io::Result<()> {
    let step = |index: usize| Progress::Step {
        text: STEPS[index].to_owned(),
    };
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
    tell(step(1));
    let files = images.open(IMAGE).await?;
    let root = Root::of(files.root.try_clone()?);
    let copied = tokio::task::spawn_blocking(move || unpack(&root)).await;
    files.close().await;
    copied.map_err(io::Error::other)??;
    // It is here now.
    if let Err(error) = images.remove(IMAGE).await {
        log!("BuildKit: the image it came in: {error}");
    }
    Ok(())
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
        let mut disk = Disk::new(PathBuf::new(), 100);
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

    #[test]
    fn a_folder_that_is_too_big_ends_it() {
        let folder = tempfile::tempdir().unwrap();
        let limit = 2_000_000_000;
        let mut disk = Disk::new(folder.path().to_owned(), limit);
        if disk.look().unwrap().is_some() {
            eprintln!("skipped: this disk is almost full");
            return;
        }
        fs::write(folder.path().join("big"), vec![1; 1 << 20]).unwrap();
        disk.limit = 1 << 19;
        disk.again = Instant::now();
        let why = disk.look().unwrap().unwrap();
        assert!(why.starts_with("it took more than its"), "{why}");
        assert!(disk.full);
    }

    #[test]
    fn only_building_is_let_through() {
        let that = Use {
            uses: Arc::new(Uses(Mutex::new((1, None)))),
            stop: Arc::default(),
        };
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
        that.stop.state().trouble = Some("the disk is full".to_owned());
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
