//! Linux machines, from the agent's side (ADR 0023): made, started, stopped
//! and deleted. Each is a folder with its files and what it was made with, on a
//! disk that [`disk`] knows.

use hidecore_guest::remove::remove_all;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::os::fd::AsFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, mpsc};
use std::time::{Duration, Instant};

use hidecore_core::desktop::For;
use hidecore_core::kvm;
use hidecore_core::machine::{
    Archive, Choices, Machine, NewMachine, Progress, Rest, STEPS, Share, Ssh, check_name, find,
};
use hidecore_core::{cgroups, subids};
use hidecore_guest::ids::{self, Ids, Owner};
use hidecore_guest::images::Images;
use hidecore_guest::places::{self, Opened};
use hidecore_guest::snapshots::{self, Taken};
use hidecore_guest::{archive, copy, owners, signed, users};
use look::{Seen, Watched};
use rustix::io::Errno;
use rustix::mount::{MountFlags, UnmountFlags, unmount};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::builder;
use crate::environment;
use crate::init::{AGENT, WINDOWS, X11, boxed, mount_fs};
use crate::reaper::{reaper, signal};
use crate::usb;
use launch::{AGAIN, Launch};
use system::Init;

pub mod asks;
pub mod devices;
pub mod disk;
mod gifts;
pub mod jobs;
pub mod launch;
pub mod look;
pub mod net;
mod said;
pub mod session;
pub mod ssh;
mod system;
pub mod tools;

/// Where the machines that run have their state, on the VM's `/run`.
pub const STATE: &str = "/run/machines";

/// Where their cgroups live.
pub const CGROUPS: &str = "/sys/fs/cgroup/machines";

/// Held while a number is taken: machines and builders have theirs from the same user IDs.
pub static TAKING: Mutex<()> = Mutex::new(());

/// The cgroup, in a machine's, of what the agent runs in it.
const HELPERS: &str = "hidecore";

const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// How long a machine's system has to come up.
const UP: Duration = Duration::from_secs(90);

/// How long it has to shut down before it is ended.
const DOWN: Duration = Duration::from_secs(20);

/// The same while the VM powers off: the host waits 20 s in all.
pub const DOWN_WITH_THE_VM: Duration = Duration::from_secs(12);

/// What a machine keeps beside its files, in `machine.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Settings {
    name: String,
    distro: String,
    release: String,
    /// The image it was made of, by its digest.
    image: String,
    /// Its machine ID, as systemd has it.
    id: String,
    /// Which range of user IDs and which address it has, not the same as any
    /// other machine's.
    number: u32,
}

/// What changes later, in the same file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Later {
    #[serde(flatten)]
    choices: Choices,
    #[serde(default)]
    rest: Rest,
    #[serde(default, skip_serializing_if = "Owner::is_usual")]
    owner: Owner,
}

#[derive(Serialize, Deserialize)]
struct File {
    #[serde(flatten)]
    settings: Settings,
    #[serde(flatten)]
    later: Later,
}

impl File {
    /// Writes it to a machine's folder, whole or not at all.
    fn write(&self, folder: &Path) -> io::Result<()> {
        let new = folder.join("machine.json.new");
        let text = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        fs::write(&new, text)?;
        fs::rename(&new, folder.join("machine.json"))
    }
}

/// The machines, and what the host has to know of those that run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct All {
    pub machines: Vec<Machine>,
    pub watched: Watched,
    /// Why some may be missing, for the user.
    pub trouble: Option<String>,
}

struct Kept {
    settings: Settings,
    later: Mutex<Later>,
    /// Held while it starts or stops, so that one waits for the other.
    run: Mutex<Option<Running>>,
    /// Whether it runs, for who does not want to wait.
    up: AtomicBool,
    /// What it did at the last look.
    seen: Mutex<Seen>,
    /// How many sessions are open in it.
    sessions: AtomicU32,
    ssh: Mutex<Ssh>,
    snapshots: Mutex<Vec<Taken>>,
    /// Held by what takes a while with its files (`jobs`). Before `run`, where both are.
    work: Mutex<()>,
}

/// What the host gives a machine as it starts.
#[derive(Clone, Debug)]
pub struct Given {
    /// The host's folders, for one without a list of its own.
    pub shares: Vec<Share>,
    /// Those of them that no machine sees.
    pub hidden: Vec<String>,
    /// The public key that opens it to `ssh`.
    pub key: Option<String>,
}

impl Kept {
    /// Changes what may change, and writes it down.
    fn change(&self, change: impl FnOnce(&mut Later)) -> io::Result<()> {
        let mut later = self.later.lock().expect("never poisoned");
        let mut new = later.clone();
        change(&mut new);
        if new == *later {
            return Ok(());
        }
        self.write_down(&new)?;
        *later = new;
        Ok(())
    }

    /// Writes down what it is and what was chosen for it, where it is now.
    fn write(&self) -> io::Result<()> {
        self.write_down(&self.later.lock().expect("never poisoned"))
    }

    fn write_down(&self, later: &Later) -> io::Result<()> {
        let file = File {
            settings: self.settings.clone(),
            later: later.clone(),
        };
        file.write(&disk::place(&self.settings.name))
    }

    /// Looks up what `ssh` has to know. The user may have another name by now.
    fn look_up_ssh(&self) {
        let place = disk::place(&self.settings.name);
        match ssh::of(&place) {
            Ok(ssh) => *self.ssh.lock().expect("never poisoned") = ssh,
            Err(error) => log!("machine {}: ssh: {error}", self.settings.name),
        }
    }

    /// Has the files of the machine's user belong to whom that user is now.
    fn hand_over(&self, ids: &Ids, root: &Path, given: bool) -> io::Result<()> {
        if ids.are_translated() {
            return Ok(());
        }
        let wanted = if given { Owner::Host } else { Owner::Machine };
        if self.later.lock().expect("never poisoned").owner == wanted {
            return Ok(());
        }
        // One that is interrupted is done again.
        self.change(|later| later.owner = Owner::Either)?;
        let owner = ids.on_disk(users::USER);
        let either = ids.owners_of_the_users();
        owners::change(root, &|id| if either.contains(&id) { owner } else { id })?;
        self.change(|later| later.owner = wanted)
    }

    /// Writes down how it is while it does not run, which is no reason to fail.
    fn now(&self, rest: Rest) {
        if let Err(error) = self.change(|later| later.rest = rest) {
            log!("machine {}: {error}", self.settings.name);
        }
    }
}

struct Running {
    ids: Ids,
    /// The machine's PID 1.
    init: i32,
    /// To start it again with.
    given: Given,
    /// Set before the agent stops it, so that its end is no surprise.
    stopping: Arc<AtomicBool>,
    ended: Arc<Ended>,
}

#[derive(Default)]
struct Ended {
    yet: Mutex<bool>,
    now: Condvar,
}

impl Ended {
    fn tell(&self) {
        *self.yet.lock().expect("never poisoned") = true;
        self.now.notify_all();
    }

    fn within(&self, time: Duration) -> bool {
        let yet = self.yet.lock().expect("never poisoned");
        let wait = self.now.wait_timeout_while(yet, time, |yet| !*yet);
        *wait.expect("never poisoned").0
    }
}

pub struct Machines {
    kept: Mutex<BTreeMap<String, Arc<Kept>>>,
    /// The names that are being made, so that two do not make the same.
    making: Mutex<Vec<(String, u32)>>,
    /// Whether the disk that new ones are on can have the same blocks in two files.
    clones: OnceLock<bool>,
    /// The agent is about to end: nothing that takes a while may hold it up.
    closing: AtomicBool,
    pub asks: asks::Asks,
    changed: watch::Sender<All>,
}

impl Default for Machines {
    fn default() -> Self {
        Self {
            kept: Mutex::default(),
            making: Mutex::default(),
            clones: OnceLock::new(),
            closing: AtomicBool::new(false),
            asks: asks::Asks::default(),
            changed: watch::Sender::new(All::default()),
        }
    }
}

/// Opens a machine's files for the app to look at, running or not (ADR 0020).
pub fn files(name: &str) -> io::Result<Opened> {
    places::machine(&disk::beside(name), name)
}

fn no_such(name: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("no machine called {name}: hidecore machine create {name} makes one"),
    )
}

impl Machines {
    /// Reads what is on the disks, and clears away what an earlier run
    /// left half made or half deleted.
    pub fn load(&self) -> io::Result<()> {
        fs::create_dir_all(CGROUPS)?;
        crate::init::delegate_controllers(Path::new(CGROUPS))?;
        // One may stand still since an agent ended in the middle of a snapshot.
        for entry in fs::read_dir(CGROUPS)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                cgroups::freeze(&entry.path(), false)?;
            }
        }
        // Open to every user, as on any Linux: what they do there is their own
        // machine's. There is no udev in the VM to say so.
        for device in ["/dev/fuse", "/dev/net/tun", kvm::DEVICE] {
            // In the box they are the computer's, which has one.
            if Path::new(device).exists() && !boxed() {
                fs::set_permissions(device, fs::Permissions::from_mode(0o666))?;
            }
        }
        let mut left = Vec::new();
        for folder in disk::all() {
            fs::create_dir_all(&folder)?;
            // Nobody in the VM looks in: a machine's setuid programs are no
            // business of any other's.
            fs::set_permissions(&folder, fs::Permissions::from_mode(0o700))?;
            left.append(&mut snapshots::recover(&folder)?);
        }
        left.append(&mut disk::recover()?);
        let mut kept = self.kept.lock().expect("never poisoned");
        for entry in disk::entries()? {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || kept.contains_key(&*name) {
                continue;
            }
            let file = fs::read(path.join("machine.json"))
                .and_then(|text| serde_json::from_slice(&text).map_err(io::Error::other));
            match file {
                Ok(file) => keep(&mut kept, file),
                // Its files stay for who can do something with them.
                Err(error) => log!("machine in {}: {error}", path.display()),
            }
        }
        drop(kept);
        std::thread::spawn(move || left.iter().for_each(|path| remove(path)));
        self.tell();
        Ok(())
    }

    /// Whether what is in a folder of the machines can be cloned where it is.
    fn clones(&self, folder: &Path) -> bool {
        // Asked only of the disk that stays the one for new machines, since the answer is kept.
        disk::is_for_new(folder)
            && *(self.clones).get_or_init(|| snapshots::clones(&disk::for_new()))
    }

    /// Every machine, now and whenever one changes.
    pub fn watch(&self) -> watch::Receiver<All> {
        self.changed.subscribe()
    }

    fn tell(&self) {
        let kept = self.kept.lock().expect("never poisoned");
        let mut all = All::default();
        for one in kept.values() {
            let running = one.up.load(Ordering::SeqCst);
            let mut seen = one.seen.lock().expect("never poisoned");
            if !running {
                *seen = Seen::default();
            }
            let later = one.later.lock().expect("never poisoned");
            all.watched.folders.extend(seen.watched.folders.clone());
            all.watched.files.extend(seen.watched.files.clone());
            all.machines.push(Machine {
                name: one.settings.name.clone(),
                distro: one.settings.distro.clone(),
                release: one.settings.release.clone(),
                running,
                ports: seen.ports.clone(),
                shells: one.sessions.load(Ordering::SeqCst),
                windows: 0,
                left: seen.left.clone(),
                rest: later.rest,
                choices: later.choices.clone(),
                ssh: one.ssh.lock().expect("never poisoned").clone(),
                commands: false,
                snapshots: one.snapshots(),
                clones: self.clones(&disk::place(&one.settings.name)),
            });
        }
        all.trouble = disk::trouble();
        self.changed.send_if_modified(|current| {
            let new = *current != all;
            *current = all;
            new
        });
    }

    fn get(&self, name: &str) -> io::Result<Arc<Kept>> {
        let kept = self.kept.lock().expect("never poisoned");
        kept.get(name).cloned().ok_or_else(|| no_such(name))
    }

    /// Makes a machine, which does not run then. Ends early once `gone` says
    /// that nobody waits for it.
    pub fn make(
        &self,
        new: &NewMachine,
        tell: &mut dyn FnMut(Progress),
        gone: &Arc<AtomicBool>,
    ) -> io::Result<()> {
        check_name(&new.name).map_err(io::Error::other)?;
        let asked = format!("{}:{}", new.distro, new.release);
        let (distro, release) = find(&asked).map_err(io::Error::other)?;
        let number = self.reserve(&new.name)?;
        let made = self.make_reserved(new, distro, release, number, tell, gone);
        let mut making = self.making.lock().expect("never poisoned");
        making.retain(|(name, _)| *name != new.name);
        drop(making);
        let file = made?;
        keep(&mut self.kept.lock().expect("never poisoned"), file);
        self.tell();
        Ok(())
    }

    /// Takes a name and a number that no machine has.
    fn reserve(&self, name: &str) -> io::Result<u32> {
        let _taking = TAKING.lock().expect("never poisoned");
        let builders = builder::numbers()?;
        let kept = self.kept.lock().expect("never poisoned");
        let mut making = self.making.lock().expect("never poisoned");
        if kept.contains_key(name) || making.iter().any(|(one, _)| one == name) {
            return Err(io::Error::other(format!(
                "there is a machine called {name}"
            )));
        }
        let room = ids::room(boxed())?.min(net::MOST);
        if room == 0 {
            return Err(io::Error::other(subids::MISSING));
        }
        let number = (0..room)
            .find(|number| {
                kept.values().all(|one| one.settings.number != *number)
                    && making.iter().all(|(_, one)| one != number)
                    && !builders.contains(number)
            })
            .ok_or_else(|| {
                io::Error::other(format!("there are {room} machines, and no room for more"))
            })?;
        making.push((name.to_owned(), number));
        Ok(number)
    }

    /// The numbers that machines have, and those that are being made. Whoever takes one that is not
    /// among them holds [`TAKING`].
    pub fn numbers(&self) -> Vec<u32> {
        let kept = self.kept.lock().expect("never poisoned");
        let making = self.making.lock().expect("never poisoned");
        let kept = kept.values().map(|one| one.settings.number);
        kept.chain(making.iter().map(|(_, number)| *number))
            .collect()
    }

    fn make_reserved(
        &self,
        new: &NewMachine,
        distro: &hidecore_core::machine::Distro,
        release: &str,
        number: u32,
        tell: &mut dyn FnMut(Progress),
        gone: &Arc<AtomicBool>,
    ) -> io::Result<File> {
        disk::ready()?;
        let machines = disk::for_new();
        // Not a name a machine can have, until it is whole.
        let place = machines.join(format!(".new-{}", new.name));
        remove(&place);
        fs::create_dir(&place)?;
        // Without folders, so without the host's user.
        let ids = Ids::of(number, false, boxed());
        let made = (|| {
            let root = place.join("root");
            let image = match distro.archive_here() {
                Some(archive) => files_in(archive, &ids, &place, &root, tell, gone)?,
                None => files_of(distro, release, &ids, &root, tell, gone)?,
            };
            step(tell, 2);
            let id = system::new_id()?;
            system::before(&root, &ids, &new.name)?;
            let script = system::script(distro.id).to_owned();
            self.run_script(&new.name, number, &root, script, tell, gone)
                .map_err(doing("its packages could not be installed"))?;
            system::after(&root, &ids, new, &id)?;
            let settings = Settings {
                name: new.name.clone(),
                distro: new.distro.clone(),
                release: new.release.clone(),
                image,
                id,
                number,
            };
            let later = Later {
                choices: new.choices.clone(),
                rest: Rest::Off,
                owner: Owner::Machine,
            };
            let file = File { settings, later };
            file.write(&place)?;
            rustix::fs::sync();
            if gone.load(Ordering::SeqCst) {
                return Err(io::Error::other("given up"));
            }
            fs::rename(&place, machines.join(&new.name))?;
            Ok(file)
        })();
        if made.is_err() {
            remove(&place);
            remove_windows(&new.name);
        }
        made
    }

    /// Runs a script as root in a machine that has no init yet, with the
    /// network and without any of the host's folders.
    fn run_script(
        &self,
        name: &str,
        number: u32,
        root: &Path,
        script: String,
        tell: &mut dyn FnMut(Progress),
        gone: &Arc<AtomicBool>,
    ) -> io::Result<()> {
        let launch = Launch {
            name: name.to_owned(),
            ids: Ids::of(number, false, boxed()),
            root: root.to_owned(),
            shares: Vec::new(),
            hidden: Vec::new(),
            way: net::Way::Bridge {
                number,
                address: net::Address::new(net::bridge()?, number),
            },
            cgroup: Path::new(CGROUPS).join(name),
            only: None,
            kvm: false,
            system: None,
            script,
        };
        let file = prepare(&launch)?;
        let mut command = launcher(&file);
        let mut spawned = reaper().spawn(command.stderr(Stdio::piped()))?;
        let output = spawned.stderr.take().expect("a pipe");
        // Read on a thread, to notice meanwhile that nobody waits any more.
        let (say, said) = mpsc::channel();
        let reading = std::thread::spawn(move || {
            const LAST: usize = 12;
            let mut last = std::collections::VecDeque::new();
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if let Some(progress) = said::progress(&line) {
                    let _ = say.send(progress);
                    continue;
                }
                if last.len() == LAST {
                    last.pop_front();
                }
                last.push_back(line);
            }
            Vec::from(last)
        });
        let exit = loop {
            // Five times a second is enough to look at.
            if let Some(progress) = said.try_iter().last() {
                tell(progress);
            }
            match spawned.exit.recv_timeout(Duration::from_millis(200)) {
                Ok(exit) => break exit,
                Err(mpsc::RecvTimeoutError::Timeout) if gone.load(Ordering::SeqCst) => {
                    clear(name)?;
                    return Err(io::Error::other("given up"));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(error) => return Err(io::Error::other(error)),
            }
        };
        clear(name)?;
        let last = reading.join().unwrap_or_default();
        if exit.code == Some(0) {
            return Ok(());
        }
        Err(io::Error::other(format!("{exit}:\n{}", last.join("\n"))))
    }

    /// Starts a machine and waits until its system is up. One that runs is
    /// left as it is.
    pub fn start(self: &Arc<Self>, name: &str, given: Given) -> io::Result<()> {
        let kept = self.get(name)?;
        let mut run = kept.run.lock().expect("never poisoned");
        if run.is_some() {
            return Ok(());
        }
        let begin = Instant::now();
        *run = Some(self.start_locked(&kept, given)?);
        kept.now(Rest::WithTheVm);
        kept.look_up_ssh();
        kept.up.store(true, Ordering::SeqCst);
        drop(run);
        log!("machine {name}: up in {} ms", begin.elapsed().as_millis());
        self.tell();
        Ok(())
    }

    fn start_locked(self: &Arc<Self>, kept: &Arc<Kept>, given: Given) -> io::Result<Running> {
        let settings = &kept.settings;
        let name = &settings.name;
        let choices = kept.later.lock().expect("never poisoned").choices.clone();
        let virtual_machines = choices.virtual_machines;
        let own = choices.shares;
        if usb::is_there() {
            devices::choose(name, &choices.devices)?;
        }
        let shares = own.unwrap_or_else(|| given.shares.clone());
        if virtual_machines && !Path::new(kvm::DEVICE).exists() {
            log!("machine {name}: there is no {} to give it", kvm::DEVICE);
        }
        if settings.number >= ids::room(boxed())? {
            return Err(io::Error::other(subids::MISSING));
        }
        let ids = Ids::of(settings.number, !shares.is_empty(), boxed());
        let place = disk::place(name);
        let root = place.join("root");
        kept.hand_over(&ids, &root, !shares.is_empty())?;
        let launch = Launch {
            name: name.clone(),
            ids,
            root,
            shares,
            hidden: given.hidden.clone(),
            way: net::Way::Bridge {
                number: settings.number,
                address: net::Address::new(net::bridge()?, settings.number),
            },
            cgroup: Path::new(CGROUPS).join(name),
            only: None,
            kvm: virtual_machines,
            system: Some(settings.id.clone()),
            script: String::new(),
        };
        let file = prepare(&launch)?;
        ssh::prepare(
            &place,
            &Path::new(STATE).join(name),
            &ids,
            given.key.as_deref(),
        )?;
        let state = Path::new(STATE).join(name);
        let asks = asks::listen(self, name, ids, &state.join("asks"))?;
        if let Err(error) = asks::put_tools(&launch.root, &ids) {
            log!("machine {name}: {error}");
        }
        let shared = state.join("shared");
        let notify = UnixDatagram::bind(shared.join("notify"))?;
        fs::set_permissions(shared.join("notify"), fs::Permissions::from_mode(0o666))?;

        let mut spawned = reaper().spawn(&mut launcher(&file))?;
        let mut told = BufReader::new(spawned.stdout.take().expect("a pipe"));
        let mut line = String::new();
        told.read_line(&mut line)?;
        let init = line
            .strip_prefix("init ")
            .and_then(|pid| pid.trim().parse().ok())
            .ok_or_else(|| {
                io::Error::other(format!("{name} did not start: see `hidecore logs --vm`"))
            })?;

        let running = Running {
            ids,
            init,
            given: given.clone(),
            stopping: Arc::default(),
            ended: Arc::default(),
        };
        let (stopping, ended) = (running.stopping.clone(), running.ended.clone());
        let (this, machine) = (self.clone(), kept.clone());
        std::thread::spawn(move || {
            let exit = spawned.exit.recv();
            drop(asks);
            ended.tell();
            if stopping.load(Ordering::SeqCst) {
                return;
            }
            let code = exit.ok().and_then(|exit| u8::try_from(exit.code?).ok());
            let init = Init::of(&machine.settings.distro);
            let again = code.is_some_and(|code| code == AGAIN || init.starts_again(code));
            this.ended_by_itself(&machine, &stopping, again.then_some(given));
        });

        if let Err(error) = wait_until_up(&notify, &shared.join("ready"), &running.ended) {
            let said = fs::read_to_string(shared.join("console")).unwrap_or_default();
            let said: Vec<_> = said.lines().rev().take(10).collect();
            let said: Vec<_> = said.into_iter().rev().collect();
            running.stopping.store(true, Ordering::SeqCst);
            clear(name)?;
            return Err(io::Error::other(format!(
                "{name} did not come up ({error}):\n{}",
                said.join("\n")
            )));
        }
        Ok(running)
    }

    /// The machine was turned off or restarted from inside, or broke.
    fn ended_by_itself(
        self: &Arc<Self>,
        kept: &Arc<Kept>,
        whose: &Arc<AtomicBool>,
        again: Option<Given>,
    ) {
        let name = &kept.settings.name;
        let mut run = kept.run.lock().expect("never poisoned");
        // It may be another run's by now.
        if !run
            .as_ref()
            .is_some_and(|run| Arc::ptr_eq(&run.stopping, whose))
        {
            return;
        }
        *run = None;
        if let Err(error) = clear(name) {
            log!("machine {name}: {error}");
        }
        let started = again.map(|given| self.start_locked(kept, given));
        match started {
            Some(Ok(running)) => {
                log!("machine {name}: restarted from inside");
                *run = Some(running);
            }
            Some(Err(error)) => log!("machine {name}: {error}"),
            None => log!("machine {name}: turned off from inside"),
        }
        if run.is_none() {
            kept.now(Rest::Off);
        }
        kept.up.store(run.is_some(), Ordering::SeqCst);
        drop(run);
        self.tell();
    }

    /// Shuts a machine down, and ends it if it does not within `grace`.
    pub fn stop(&self, name: &str) -> io::Result<()> {
        let kept = self.get(name)?;
        let mut run = kept.run.lock().expect("never poisoned");
        kept.now(Rest::Off);
        self.stop_locked(&kept, &mut run, DOWN)
    }

    /// Shuts down a machine that nobody uses, as it was a moment ago.
    pub fn put_to_sleep(&self, name: &str) -> io::Result<()> {
        let kept = self.get(name)?;
        let mut run = kept.run.lock().expect("never poisoned");
        if run.is_none() {
            return Ok(());
        }
        if kept.sessions.load(Ordering::SeqCst) > 0 {
            return Err(io::Error::other(format!("a shell is open in {name}")));
        }
        kept.now(Rest::Asleep);
        self.stop_locked(&kept, &mut run, DOWN)
    }

    /// Changes what was chosen for a machine.
    pub fn choose(&self, name: &str, choices: Choices) -> io::Result<()> {
        let kept = self.get(name)?;
        if usb::is_there() {
            devices::choose(name, &choices.devices)?;
        }
        kept.change(|later| later.choices = choices)?;
        kept.seen.lock().expect("never poisoned").look_again();
        self.tell();
        Ok(())
    }

    fn stop_locked(
        &self,
        kept: &Kept,
        run: &mut MutexGuard<Option<Running>>,
        grace: Duration,
    ) -> io::Result<()> {
        let Some(running) = run.take() else {
            return Ok(());
        };
        let name = &kept.settings.name;
        running.stopping.store(true, Ordering::SeqCst);
        let halt = match Init::of(&kept.settings.distro) {
            Init::Systemd => crate::sys::HALT,
            Init::OpenRc => crate::sys::POWER_OFF,
        };
        signal(running.init, halt);
        let down = match Init::of(&kept.settings.distro) {
            Init::Systemd => running.ended.within(grace),
            Init::OpenRc => within_openrc(name, &running.ended, grace),
        };
        if !down {
            log!("machine {name}: did not shut down in {grace:?}: ending it");
        }
        kept.up.store(false, Ordering::SeqCst);
        let cleared = clear(name);
        self.tell();
        cleared
    }

    /// Shuts all of them down at once, for a VM that powers off.
    pub fn stop_all(&self, grace: Duration) {
        self.closing.store(true, Ordering::SeqCst);
        let all: Vec<_> = {
            let kept = self.kept.lock().expect("never poisoned");
            kept.values().cloned().collect()
        };
        std::thread::scope(|scope| {
            for kept in &all {
                scope.spawn(move || {
                    let mut run = kept.run.lock().expect("never poisoned");
                    if let Err(error) = self.stop_locked(kept, &mut run, grace) {
                        log!("machine {}: {error}", kept.settings.name);
                    }
                });
            }
        });
    }

    /// Stops a machine and deletes it. It is gone at once; its space comes
    /// back in the background.
    pub fn delete(&self, name: &str) -> io::Result<()> {
        let kept = self.get(name)?;
        let _work = kept.begin()?;
        let mut run = kept.run.lock().expect("never poisoned");
        self.stop_locked(&kept, &mut run, DOWN)?;
        let place = snapshots::set_aside(&disk::beside(name), &disk::place(name))?;
        remove_windows(name);
        devices::forget(name);
        self.kept.lock().expect("never poisoned").remove(name);
        drop(run);
        self.tell();
        std::thread::spawn(move || remove(&place));
        Ok(())
    }

    /// The PID 1 of a machine that runs, its IDs, and what that PID 1 is.
    fn running(&self, name: &str) -> io::Result<(i32, Ids, Init)> {
        let kept = self.get(name)?;
        let run = kept.run.lock().expect("never poisoned");
        let running = run
            .as_ref()
            .ok_or_else(|| io::Error::other(format!("{name} does not run")))?;
        let init = Init::of(&kept.settings.distro);
        Ok((running.init, running.ids, init))
    }
}

fn keep(kept: &mut BTreeMap<String, Arc<Kept>>, File { settings, later }: File) {
    let machine = Kept {
        run: Mutex::default(),
        up: AtomicBool::new(false),
        seen: Mutex::default(),
        sessions: AtomicU32::new(0),
        ssh: Mutex::default(),
        snapshots: Mutex::default(),
        work: Mutex::default(),
        later: Mutex::new(later),
        settings,
    };
    machine.look_up_ssh();
    machine.look_up_snapshots();
    kept.insert(machine.settings.name.clone(), Arc::new(machine));
}

/// The kernel's own words do not say what they are about.
fn doing(what: &str) -> impl Fn(io::Error) -> io::Error + '_ {
    move |error| io::Error::new(error.kind(), format!("{what}: {error}"))
}

fn step(tell: &mut dyn FnMut(Progress), index: usize) {
    tell(Progress::Step {
        text: STEPS[index].to_owned(),
    });
}

/// Gets an archive, checks its signature and unpacks it into `root`. Returns
/// which one it was.
fn files_in(
    archive: &Archive,
    ids: &Ids,
    place: &Path,
    root: &Path,
    tell: &mut dyn FnMut(Progress),
    gone: &AtomicBool,
) -> io::Result<String> {
    let stop = || gone.load(Ordering::SeqCst);
    step(tell, 0);
    let file = place.join("archive");
    let signed = archive::fetch(
        archive.url,
        signed::ARCH_LINUX_ARM,
        archive.not_before,
        &file,
        &mut |done, total| tell(Progress::Bytes { done, total }),
        &stop,
    )
    .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", archive.title)))?;
    step(tell, 1);
    let opened = fs::File::open(&file)?;
    // Its space comes back as soon as it is unpacked.
    fs::remove_file(&file)?;
    archive::unpack(opened, root, &stop).map_err(doing("unpacking the archive"))?;
    if !ids.are_translated() {
        // Those of the box, until here.
        let theirs = |id| {
            if id < subids::MACHINE {
                ids.on_disk(id)
            } else {
                id
            }
        };
        owners::change(root, &theirs).map_err(doing("giving its files to its users"))?;
    }
    Ok(format!("{} signed at {}", archive.url, signed.at))
}

/// Gets the distribution's image and unpacks it into `root`. Returns its
/// digest.
fn files_of(
    distro: &hidecore_core::machine::Distro,
    release: &str,
    ids: &Ids,
    root: &Path,
    tell: &mut dyn FnMut(Progress),
    gone: &Arc<AtomicBool>,
) -> io::Result<String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        step(tell, 0);
        let images = Images::of(&environment::engine()?);
        let mut errors = Vec::new();
        let mut found = None;
        for repository in distro.repositories {
            let reference = format!("{repository}:{release}");
            let given_up = async {
                while !gone.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            };
            let pulled = tokio::select! {
                pulled = images.pull(&reference, |done, total| {
                    tell(Progress::Bytes { done, total });
                }) => pulled,
                () = given_up => return Err(io::Error::other("given up")),
            };
            match pulled {
                Ok(()) => {
                    found = Some(reference);
                    break;
                }
                Err(error) => errors.push(error.to_string()),
            }
        }
        let reference = found.ok_or_else(|| {
            io::Error::other(format!("its image could not be had: {}", errors.join("; ")))
        })?;
        step(tell, 1);
        let files = images.open(&reference).await;
        let files = files.map_err(doing("reading its image"))?;
        let copied = copy::tree(files.root.as_fd(), root, &|id| ids.of_a_file(id), &|| {
            gone.load(Ordering::SeqCst)
        });
        files.close().await;
        copied.map_err(doing("copying its files"))?;
        if let Err(error) = images.forget_old().await {
            log!("old images: {error}");
        }
        images.digest(&reference).await
    })
}

/// Clears what an earlier run left and writes down how to run this one.
/// Returns the file.
pub fn prepare(launch: &Launch) -> io::Result<PathBuf> {
    clear_at(&launch.cgroup, &launch.name)?;
    let state = Path::new(STATE).join(&launch.name);
    let shared = state.join("shared");
    fs::create_dir_all(&shared)?;
    // What a builder writes there is bounded: `/run` has no limit of its own.
    if launch.only.is_some() {
        let flags = MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC;
        let options = "size=1m,nr_inodes=64,mode=755";
        mount_fs("tmpfs", &shared.to_string_lossy(), "tmpfs", flags, options)?;
    }
    let root = launch.ids.outside(0);
    for name in ["console", "ready", "down"] {
        let file = shared.join(name);
        fs::write(&file, "")?;
        std::os::unix::fs::chown(&file, Some(root), Some(root))?;
    }
    let file = state.join("launch.json");
    fs::write(&file, serde_json::to_vec(launch).map_err(io::Error::other)?)?;
    Ok(file)
}

pub fn launcher(file: &Path) -> Command {
    let mut command = Command::new(AGENT);
    command
        .arg("machine-outside")
        .arg(file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    command
}

/// Waits until a machine with OpenRC has shut down. Busybox's init sleeps for a
/// second before it kills what is left, and for one more in case someone reads
/// its last words on a serial line: once the services are down and nothing but
/// it is left, there is nothing to wait for.
fn within_openrc(name: &str, ended: &Ended, grace: Duration) -> bool {
    let down = Path::new(STATE).join(name).join("shared/down");
    let cgroup = Path::new(CGROUPS).join(name);
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        if ended.within(Duration::from_millis(20)) {
            return true;
        }
        let services_down = fs::metadata(&down).is_ok_and(|down| down.len() > 0);
        if services_down && !look::has_programs(&cgroup) {
            return true;
        }
    }
    false
}

/// Ends whatever is left of a machine's run.
fn clear(name: &str) -> io::Result<()> {
    clear_at(&Path::new(CGROUPS).join(name), name)
}

pub fn clear_at(cgroup: &Path, name: &str) -> io::Result<()> {
    environment::kill_cgroup(cgroup)?;
    environment::remove_cgroup(cgroup)?;
    let state = Path::new(STATE).join(name);
    // A builder's folder that it shares is a file system of its own.
    match unmount(state.join("shared"), UnmountFlags::DETACH) {
        // There is none, or it is a folder like any other.
        Ok(()) | Err(Errno::INVAL | Errno::NOENT) => {}
        Err(error) => return Err(error.into()),
    }
    match remove_all(&state) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Waits for the machine's init to say that all it starts by itself has
/// started: systemd to the socket, and what comes last in Alpine's `inittab` in
/// the file.
fn wait_until_up(notify: &UnixDatagram, ready: &Path, ended: &Ended) -> io::Result<()> {
    notify.set_read_timeout(Some(Duration::from_millis(100)))?;
    let deadline = Instant::now() + UP;
    let mut message = [0; 4096];
    while Instant::now() < deadline {
        match notify.recv(&mut message) {
            Ok(len) => {
                let text = String::from_utf8_lossy(&message[..len]);
                if text.lines().any(|line| line == "READY=1") {
                    return Ok(());
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(error) => return Err(error),
        }
        if fs::metadata(ready).is_ok_and(|ready| ready.len() > 0) {
            return Ok(());
        }
        if ended.within(Duration::ZERO) {
            return Err(io::Error::other("its system ended"));
        }
    }
    Err(io::Error::other(format!("nothing for {} s", UP.as_secs())))
}

/// Deletes a folder with all that is in it.
fn remove(path: &Path) {
    match remove_all(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            log!("deleting {}: {error}", path.display());
        }
        _ => {}
    }
}

/// The ways of a machine that is gone to the computer's desktop.
fn remove_windows(name: &str) {
    let machine = For::Machine(name.to_owned());
    for sockets in [WINDOWS, X11] {
        remove(&machine.folder(Path::new(sockets)));
    }
}

/// The user's name in new machines, from the host's.
fn user_of(new: &NewMachine) -> String {
    users::name_for(&new.user)
}
