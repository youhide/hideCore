//! Windows of Linux programs on the Mac's screen, from the agent's side (ADR 0040, 5): the sockets
//! that programs find, who is told that somebody waits at one, and the compositor, which runs only
//! while there is something for it to do.
//!
//! The folders for the sockets are always there, and empty while windows are off: they are mounted
//! where a container or a machine starts, and windows can be turned on later.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use hidecore_core::desktop::{self, For, SOCKET};
use hidecore_desktop::handover::{self, Connected, Handover};
use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll};
use rustix::io::Errno;
use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair, sockopt};
use tokio::sync::watch;

use crate::environment::{kill_cgroup, remove_cgroup};
use crate::init::{self, WINDOWS};
use crate::reaper::{Exit, reaper};
use crate::x11;

/// The compositor in the base image, the user that it is, whom nobody else is, and the folder that
/// is all it sees.
const COMPOSITOR: &str = "/usr/bin/hidecore-compositor";
const USER: u32 = 60_990;
const PLACE: &str = "/run/compositor";
const CGROUP: &str = "/sys/fs/cgroup/windows";

/// How long a program waits for somebody who shows windows.
const PATIENCE: Duration = Duration::from_secs(30);

/// How long the compositor may take to hear something.
const HEARS: Duration = Duration::from_secs(5);

/// A compositor that ends sooner than this did nothing for anybody.
const SOON: Duration = Duration::from_secs(10);

/// How long nobody is asked for after that, the first time. Each time it is twice as long.
const REST: Duration = Duration::from_secs(1);
const LONGEST_REST: Duration = Duration::from_secs(10 * 60);

const OFF: &str = "windows of Linux programs are off";

/// What the host is told.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Now {
    pub windows: desktop::Windows,
    /// How many programs of each machine are connected.
    pub machines: BTreeMap<String, u32>,
}

/// Runs the compositor, or stands in for it.
trait Runs: Send + Sync {
    /// Starts it, with `input` as its standard input.
    fn start(&self, input: OwnedFd) -> io::Result<()>;
    /// Ends it, and returns when it has ended.
    fn end(&self) -> io::Result<()>;
    /// What was wrong with one that ended by itself.
    fn why(&self) -> Option<String>;
}

pub struct Windows {
    folder: PathBuf,
    compositor: Box<dyn Runs>,
    x11: Arc<x11::Servers>,
    state: Mutex<State>,
    now: watch::Sender<Now>,
    /// Has the thread look again at what it waits for.
    changed: OwnedFd,
}

#[derive(Default)]
struct State {
    is_on: bool,
    /// There is a thread that sees to the sockets.
    is_watched: bool,
    /// The machines whose programs may open windows.
    machines: BTreeSet<String>,
    doors: BTreeMap<For, Arc<UnixListener>>,
    /// The way to the compositor, while it runs.
    control: Option<Arc<OwnedFd>>,
    programs: BTreeMap<For, u32>,
    screen: Option<Screen>,
    /// The last number of a screen.
    last_screen: u64,
    /// Since when somebody waits for a screen, and which time that is.
    waits: Option<(u64, Instant)>,
    last_wait: u64,
    /// When the compositor was started.
    started: Option<Instant>,
    /// How often one after the other ended too soon, and until when nobody is asked for.
    failures: u32,
    rests: Option<Instant>,
}

/// Who shows the windows.
struct Screen {
    number: u64,
    /// Whether a program was connected while it was there.
    served: bool,
}

/// Holds the place of who shows the windows. That one is gone when this is.
pub struct Shown {
    windows: Arc<Windows>,
    number: u64,
}

impl Windows {
    pub fn new() -> io::Result<Self> {
        let x11 = x11::Servers::new()?;
        Self::with(PathBuf::from(WINDOWS), Box::<InACgroup>::default(), x11)
    }

    fn with(folder: PathBuf, compositor: Box<dyn Runs>, x11: x11::Servers) -> io::Result<Self> {
        Ok(Self {
            folder,
            compositor,
            x11: Arc::new(x11),
            state: Mutex::default(),
            now: watch::Sender::default(),
            changed: eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?,
        })
    }

    /// Makes the folder for the sockets. Before anything starts that has it mounted.
    pub fn prepare(&self) -> io::Result<()> {
        make_folder(&self.folder)?;
        // What a container can be given has to be there.
        make_folder(&For::Containers.folder(&self.folder))?;
        self.x11.prepare()
    }

    pub fn watch(&self) -> watch::Receiver<Now> {
        self.now.subscribe()
    }

    /// Programs can open windows from now on, or no more. Returns once that is so.
    pub fn set(self: &Arc<Self>, on: bool) -> io::Result<()> {
        if init::boxed() {
            return Err(io::Error::other(
                "windows open on this computer's own desktop here",
            ));
        }
        self.turn(on)
    }

    fn turn(self: &Arc<Self>, on: bool) -> io::Result<()> {
        let mut state = self.state();
        if on && !state.is_watched {
            let windows = self.clone();
            let thread = std::thread::Builder::new().name("windows".into());
            thread.spawn(move || windows.look())?;
            state.is_watched = true;
        }
        state.is_on = on;
        let done = match on {
            true => self.put_up(&mut state),
            false => {
                // Who waits is turned away as the socket closes, and who is connected as the
                // compositor ends.
                for whose in std::mem::take(&mut state.doors).into_keys() {
                    self.take_down(&whose);
                }
                state.waits = None;
                self.end(&mut state)
            }
        };
        self.tell(&state);
        done
    }

    /// Says which machines may have windows.
    pub fn of_machines(&self, machines: impl Iterator<Item = String>) {
        let mut state = self.state();
        state.machines = machines.collect();
        if state.is_on
            && let Err(error) = self.put_up(&mut state)
        {
            log!("windows of Linux programs: {error}");
        }
        self.tell(&state);
    }

    /// Takes in who shows the windows, in the place of the one before, and starts the compositor
    /// if it does not run.
    pub fn show(self: &Arc<Self>) -> io::Result<(Shown, UnixStream)> {
        let mut state = self.state();
        if !state.is_on {
            return Err(io::Error::other(OFF));
        }
        state.waits = None;
        let begun: io::Result<_> = (|| {
            let (ours, theirs) = UnixStream::pair()?;
            self.start(&mut state)?;
            state.say(&Handover::Screen, Some(&theirs.into()))?;
            Ok(ours)
        })();
        let ours = match begun {
            Ok(ours) => ours,
            Err(error) => {
                // That it cannot be told anything says less than how it ended.
                let why = self.compositor.why().unwrap_or(error.to_string());
                self.failed(&mut state, &why);
                self.turn_away(&state);
                self.tell(&state);
                return Err(error);
            }
        };
        state.last_screen += 1;
        let number = state.last_screen;
        let served = state.programs.values().any(|programs| *programs > 0);
        state.screen = Some(Screen { number, served });
        self.tell(&state);
        let windows = self.clone();
        Ok((Shown { windows, number }, ours))
    }

    /// Who showed the windows is gone.
    fn hide(&self, number: u64) {
        let mut state = self.state();
        let is_that = |screen: &mut Screen| screen.number == number;
        let Some(screen) = state.screen.take_if(is_that) else {
            return;
        };
        // Whoever is still there is no reason to ask for another one: the user may have quit it.
        if state.has_no_programs() {
            if let Err(error) = self.end(&mut state) {
                log!("windows of Linux programs: {error}");
            }
            // It came to nothing. They would wait for ever.
            if !screen.served {
                self.turn_away(&state);
            }
        }
        self.x11.renew();
        self.tell(&state);
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("never poisoned")
    }

    /// The host hears of it, and the thread too.
    fn tell(&self, state: &State) {
        self.tell_the_host(state);
        // It cannot be full: the thread empties it.
        let _ = rustix::io::write(&self.changed, &1u64.to_ne_bytes());
    }

    fn tell_the_host(&self, state: &State) {
        let programs = state.programs.iter();
        let machines = programs.filter_map(|(whose, programs)| match whose {
            For::Machine(name) => Some((name.clone(), *programs)),
            For::Containers => None,
        });
        let now = Now {
            windows: desktop::Windows {
                on: state.is_on,
                programs: state.programs.values().sum(),
                waits: state.waits.map(|(number, _)| number),
            },
            machines: machines.filter(|(_, programs)| *programs > 0).collect(),
        };
        self.now.send_if_modified(|before| {
            let is_new = *before != now;
            *before = now;
            is_new
        });
    }

    /// Has a socket where there is to be one, and none elsewhere.
    fn put_up(&self, state: &mut State) -> io::Result<()> {
        let machines = state.machines.iter().cloned().map(For::Machine);
        let wanted: BTreeSet<_> = machines.chain([For::Containers]).collect();
        let is_there = |whose: &For| whose.folder(&self.folder).join(SOCKET).exists();
        // A machine that was deleted took its socket along, and there may be a new one of its name.
        let gone = |whose: &For| !wanted.contains(whose) || !is_there(whose);
        let gone: Vec<_> = state
            .doors
            .keys()
            .filter(|one| gone(one))
            .cloned()
            .collect();
        for whose in gone {
            state.doors.remove(&whose);
            self.take_down(&whose);
            if state.control.is_some() {
                let machine = machine_of(&whose);
                state.say(&Handover::Gone { machine }, None)?;
            }
        }
        for whose in wanted {
            if state.doors.contains_key(&whose) {
                continue;
            }
            let door = Arc::new(self.open(&whose)?);
            if state.control.is_some() {
                state.say_door(&whose, &door)?;
            }
            state.doors.insert(whose, door);
        }
        Ok(())
    }

    fn open(&self, whose: &For) -> io::Result<UnixListener> {
        let folder = whose.folder(&self.folder);
        make_folder(&folder)?;
        let path = folder.join(SOCKET);
        self.take_down(whose);
        let door = UnixListener::bind(&path)?;
        door.set_nonblocking(true)?;
        // Any user of the machine: whoever finds it is meant.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666))?;
        // Programs that know Wayland have windows without.
        if let Err(error) = self.x11.open(whose, &path) {
            log!("X11 programs: {error}");
        }
        Ok(door)
    }

    /// Whoever waits hears that nobody comes.
    fn turn_away(&self, state: &State) {
        state.turn_away();
        self.x11.turn_away();
    }

    fn take_down(&self, whose: &For) {
        self.x11.close(whose);
        let path = whose.folder(&self.folder).join(SOCKET);
        if let Err(error) = fs::remove_file(&path)
            && error.kind() != io::ErrorKind::NotFound
        {
            log!("{}: {error}", path.display());
        }
    }

    fn start(&self, state: &mut State) -> io::Result<()> {
        if state.control.is_some() {
            return Ok(());
        }
        let flags = SocketFlags::CLOEXEC;
        let (ours, theirs) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, flags, None)?;
        // It may hang, and we must not with it.
        sockopt::set_socket_timeout(&ours, sockopt::Timeout::Send, Some(HEARS))?;
        state.started = Some(Instant::now());
        self.compositor.start(theirs)?;
        state.control = Some(Arc::new(ours));
        for (whose, door) in state.doors.clone() {
            state.say_door(&whose, &door)?;
        }
        Ok(())
    }

    fn end(&self, state: &mut State) -> io::Result<()> {
        state.programs.clear();
        state.screen = None;
        match state.control.take() {
            Some(_) => self.compositor.end(),
            None => Ok(()),
        }
    }

    /// The compositor ended by itself. If that was soon, the next one may do the same.
    fn failed(&self, state: &mut State, why: &str) {
        let lived = state.started.map(|since| since.elapsed());
        if lived.is_some_and(|lived| lived < SOON) {
            let rest = REST.saturating_mul(1 << state.failures.min(20));
            state.failures += 1;
            state.rests = Some(Instant::now() + rest.min(LONGEST_REST));
            if state.failures == 1 {
                log!(
                    "the compositor ended as soon as it began ({why}). After each time it rests longer"
                );
            }
        } else {
            state.failures = 0;
            log!("the compositor ended ({why})");
        }
        if let Err(error) = self.end(state) {
            log!("windows of Linux programs: {error}");
        }
    }

    /// Sees who comes to the sockets while no compositor does, and hears what that says.
    fn look(&self) {
        loop {
            let (control, doors, until) = {
                let mut state = self.state();
                state.rests.take_if(|until| *until <= Instant::now());
                let looks = state.control.is_none() && state.waits.is_none();
                let doors: Vec<_> = match looks && state.rests.is_none() {
                    true => state.doors.values().cloned().collect(),
                    false => Vec::new(),
                };
                let gives_up = state.waits.map(|(_, since)| since + PATIENCE);
                let until = gives_up.into_iter().chain(state.rests).min();
                (state.control.clone(), doors, until)
            };
            let mut all = vec![PollFd::new(&self.changed, PollFlags::IN)];
            all.extend(doors.iter().map(|door| PollFd::new(door, PollFlags::IN)));
            all.extend(control.iter().map(|way| PollFd::new(way, PollFlags::IN)));
            let left = until.map(|until| until.saturating_duration_since(Instant::now()));
            let left = left.and_then(|left| Timespec::try_from(left).ok());
            match poll(&mut all, left.as_ref()) {
                Ok(_) | Err(Errno::INTR) => {}
                Err(error) => {
                    log!("windows of Linux programs: {error}");
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
            let is_ready = |one: &PollFd| !one.revents().is_empty();
            if is_ready(&all[0]) {
                let _ = rustix::io::read(&self.changed, &mut [0; 8]);
            }
            let comes = all[1..=doors.len()].iter().any(is_ready);
            let says = all[1 + doors.len()..].iter().any(is_ready);

            let mut state = self.state();
            let is_same =
                |now: &Arc<OwnedFd>| control.as_ref().is_some_and(|it| Arc::ptr_eq(it, now));
            if says && state.control.as_ref().is_some_and(is_same) {
                self.hear(&mut state);
            }
            // Meanwhile somebody may have come who sees to it.
            if comes && state.is_on && state.control.is_none() {
                state.wait();
            }
            if (state.waits).is_some_and(|(_, since)| since.elapsed() >= PATIENCE) {
                state.waits = None;
                if state.control.is_none() {
                    self.turn_away(&state);
                }
            }
            self.tell_the_host(&state);
        }
    }

    /// Hears who is connected to the compositor, or that it has ended.
    fn hear(&self, state: &mut State) {
        let said = state.control.as_ref().map(handover::heard);
        let Some(Ok(Some(Connected { machine, programs }))) = said else {
            match self.compositor.why() {
                Some(why) => self.failed(state, &why),
                // As it does some time after the last program. Whoever came since is waiting.
                None => {
                    state.failures = 0;
                    if let Err(error) = self.end(state) {
                        log!("windows of Linux programs: {error}");
                    }
                }
            }
            return;
        };
        let whose = machine.map_or(For::Containers, For::Machine);
        let before = state.programs.insert(whose, programs).unwrap_or(0);
        if programs > before {
            match &mut state.screen {
                Some(screen) => screen.served = true,
                None => state.wait(),
            }
        }
        if state.screen.is_none()
            && state.has_no_programs()
            && let Err(error) = self.end(state)
        {
            log!("windows of Linux programs: {error}");
        }
    }
}

impl State {
    fn has_no_programs(&self) -> bool {
        self.programs.values().all(|programs| *programs == 0)
    }

    /// Somebody is to show windows.
    fn wait(&mut self) {
        if self.waits.is_none() {
            self.last_wait += 1;
            self.waits = Some((self.last_wait, Instant::now()));
        }
    }

    fn turn_away(&self) {
        for door in self.doors.values() {
            while door.accept().is_ok() {}
        }
    }

    fn say(&self, what: &Handover, socket: Option<&OwnedFd>) -> io::Result<()> {
        let gone = || io::Error::other("the compositor does not run");
        let control = self.control.as_ref().ok_or_else(gone)?;
        Ok(handover::send(control, what, socket)?)
    }

    fn say_door(&self, whose: &For, door: &UnixListener) -> io::Result<()> {
        let machine = machine_of(whose);
        let door = door.try_clone()?.into();
        self.say(&Handover::Programs { machine }, Some(&door))
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        let (windows, number) = (self.windows.clone(), self.number);
        // Ending the compositor may take a moment, and this is the agent's one thread.
        std::thread::spawn(move || windows.hide(number));
    }
}

fn machine_of(whose: &For) -> Option<String> {
    match whose {
        For::Containers => None,
        For::Machine(name) => Some(name.clone()),
    }
}

/// Nobody but root puts anything there.
pub fn make_folder(folder: &Path) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    fs::set_permissions(folder, fs::Permissions::from_mode(0o755))
}

/// Gives a cgroup one part in so many of the memory, and at the most so many processes.
pub fn limit(cgroup: &Path, part: u64, processes: u32) -> io::Result<()> {
    let about = rustix::system::sysinfo();
    let memory = u64::from(about.mem_unit) * about.totalram as u64;
    fs::write(cgroup.join("memory.max"), (memory / part).to_string())?;
    fs::write(cgroup.join("pids.max"), processes.to_string())
}

/// The compositor of the base image, with a limit to its memory: what a program can make it keep
/// is not all counted there.
#[derive(Default)]
struct InACgroup {
    exit: Mutex<Option<Receiver<Exit>>>,
}

impl Runs for InACgroup {
    fn start(&self, input: OwnedFd) -> io::Result<()> {
        self.end()?;
        let cgroup = Path::new(CGROUP);
        fs::create_dir_all(cgroup)?;
        // What it counts by itself is a quarter at the most.
        limit(cgroup, 2, 8)?;
        make_folder(Path::new(PLACE))?;
        let mut command = Command::new(COMPOSITOR);
        command.arg(USER.to_string()).arg(PLACE);
        // As it sees that folder.
        command.env_clear().env("XKB_CONFIG_ROOT", "/");
        command.stdin(input).stdout(Stdio::null());
        let spawned = reaper().spawn(&mut command)?;
        // It does nothing before it is told something.
        fs::write(cgroup.join("cgroup.procs"), spawned.pid.to_string())?;
        *self.exit.lock().expect("never poisoned") = Some(spawned.exit);
        Ok(())
    }

    fn end(&self) -> io::Result<()> {
        *self.exit.lock().expect("never poisoned") = None;
        let cgroup = Path::new(CGROUP);
        if !cgroup.is_dir() {
            return Ok(());
        }
        kill_cgroup(cgroup)?;
        remove_cgroup(cgroup)
    }

    fn why(&self) -> Option<String> {
        let exit = self.exit.lock().expect("never poisoned").take()?;
        // Its socket is closed a moment before it is gone.
        match exit.recv_timeout(HEARS) {
            Ok(exit) => (exit.code != Some(0)).then(|| exit.to_string()),
            Err(_) => Some("it hangs".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use hidecore_core::desktop::X11_SOCKET;

    use super::*;

    /// Stands in for the compositor.
    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<Vec<OwnedFd>>>);

    impl Runs for Fake {
        fn start(&self, input: OwnedFd) -> io::Result<()> {
            self.0.lock().unwrap().push(input);
            Ok(())
        }

        fn end(&self) -> io::Result<()> {
            self.0.lock().unwrap().clear();
            Ok(())
        }

        fn why(&self) -> Option<String> {
            Some("a test".into())
        }
    }

    impl Fake {
        fn runs(&self) -> bool {
            !self.0.lock().unwrap().is_empty()
        }

        fn is_given(&self) -> (Handover, Option<OwnedFd>) {
            handover::receive(&self.0.lock().unwrap()[0])
                .unwrap()
                .unwrap()
        }

        fn says(&self, machine: Option<&str>, programs: u32) {
            let machine = machine.map(str::to_owned);
            let what = Connected { machine, programs };
            handover::report(&self.0.lock().unwrap()[0], &what).unwrap();
        }
    }

    struct Guest {
        folder: tempfile::TempDir,
        windows: Arc<Windows>,
        compositor: Fake,
        x11: x11::tests::Fake,
    }

    impl Guest {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let compositor = Fake::default();
            let runs = Box::new(compositor.clone());
            let x11 = x11::tests::Fake::default();
            let sockets = folder.path().join("x11");
            let servers = x11::Servers::with(sockets, Box::new(x11.clone())).unwrap();
            let windows = Windows::with(folder.path().join("windows"), runs, servers).unwrap();
            windows.prepare().unwrap();
            Self {
                folder,
                windows: Arc::new(windows),
                compositor,
                x11,
            }
        }

        fn socket(&self, whose: &For) -> PathBuf {
            whose
                .folder(&self.folder.path().join("windows"))
                .join(SOCKET)
        }

        fn x11_socket(&self, whose: &For) -> PathBuf {
            whose
                .folder(&self.folder.path().join("x11"))
                .join(X11_SOCKET)
        }

        fn program(&self, whose: &For) -> UnixStream {
            UnixStream::connect(self.socket(whose)).unwrap()
        }

        fn until(&self, what: &str, is_so: impl Fn(&desktop::Windows) -> bool) {
            let since = Instant::now();
            while !is_so(&self.windows.now.borrow().windows) {
                assert!(since.elapsed() < Duration::from_secs(10), "never: {what}");
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        fn wait(&self) {
            std::thread::sleep(Duration::from_millis(100));
        }

        fn waits(&self) -> Option<u64> {
            self.windows.now.borrow().windows.waits
        }
    }

    fn is_turned_away(program: &mut UnixStream) -> bool {
        let limit = Some(Duration::from_secs(10));
        program.set_read_timeout(limit).unwrap();
        // Which it is depends on whether it was taken in first.
        match program.read(&mut [0]) {
            Ok(read) => read == 0,
            Err(error) => error.kind() == io::ErrorKind::ConnectionReset,
        }
    }

    fn work() -> For {
        For::Machine("work".into())
    }

    #[test]
    fn there_is_a_socket_for_each_who_may() {
        let guest = Guest::new();
        let names = |names: &[&str]| {
            names
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>()
        };
        guest.windows.of_machines(names(&["work"]).into_iter());
        let is_there = |whose: &For| guest.socket(whose).exists();
        assert!(!is_there(&For::Containers) && !is_there(&work()));
        assert!(guest.windows.show().is_err());
        for _ in 0..2 {
            guest.windows.turn(true).unwrap();
            assert!(is_there(&For::Containers) && is_there(&work()));
        }
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&guest.socket(&work())), 0o666);
        assert_eq!(mode(guest.socket(&work()).parent().unwrap()), 0o755);
        let other = For::Machine("other".into());
        guest.windows.of_machines(names(&["other"]).into_iter());
        assert!(is_there(&For::Containers) && is_there(&other) && !is_there(&work()));
        // Deleted and made again, before anybody looked.
        fs::remove_dir_all(guest.socket(&other).parent().unwrap()).unwrap();
        guest.windows.of_machines(names(&["other"]).into_iter());
        assert!(is_there(&other));
        guest.windows.turn(false).unwrap();
        assert!(!is_there(&For::Containers) && !is_there(&other));
        assert!(!guest.windows.now.borrow().windows.on);
    }

    #[test]
    fn a_program_has_somebody_come_and_the_old_ones_do_not() {
        let guest = Guest::new();
        guest.windows.of_machines(["work".to_owned()].into_iter());
        guest.windows.turn(true).unwrap();
        guest.wait();
        assert_eq!(guest.waits(), None);
        let _program = guest.program(&work());
        guest.until("somebody waits", |now| now.waits == Some(1));
        // One time is enough, and nothing runs for it.
        let _another = guest.program(&For::Containers);
        guest.wait();
        assert_eq!(guest.waits(), Some(1));
        assert!(!guest.compositor.runs());

        let (shown, _stream) = guest.windows.show().unwrap();
        assert_eq!(guest.waits(), None);
        for machine in [None, Some("work".to_owned())] {
            let (what, socket) = guest.compositor.is_given();
            assert_eq!(what, Handover::Programs { machine });
            // The programs are still there.
            UnixListener::from(socket.unwrap()).accept().unwrap();
        }
        assert_eq!(guest.compositor.is_given().0, Handover::Screen);
        guest.compositor.says(Some("work"), 1);
        guest.compositor.says(None, 1);
        guest.until("both", |now| now.programs == 2);
        let machines = guest.windows.now.borrow().machines.clone();
        assert_eq!(machines, BTreeMap::from([("work".to_owned(), 1)]));

        // The user quits it. Nobody asks for it again, until there is a new one.
        drop(shown);
        guest.wait();
        guest.compositor.says(None, 0);
        guest.until("one", |now| now.programs == 1);
        assert_eq!(guest.waits(), None);
        guest.compositor.says(Some("work"), 2);
        guest.until("a new one", |now| now.waits == Some(2));
        let (shown, _stream) = guest.windows.show().unwrap();
        assert_eq!(guest.compositor.is_given().0, Handover::Screen);
        // Another one in its place. That the first is gone means nothing then.
        let (_other, _stream) = guest.windows.show().unwrap();
        drop(shown);
        guest.wait();
        assert!(guest.compositor.runs() && guest.windows.state().screen.is_some());

        // It ends by itself. Who comes after it has to be seen to.
        guest.compositor.says(Some("work"), 0);
        guest.until("no more", |now| now.programs == 0);
        assert!(guest.compositor.runs());
        guest.compositor.0.lock().unwrap().clear();
        let _program = guest.program(&work());
        guest.until("the next one", |now| now.waits == Some(3));
    }

    #[test]
    fn an_x11_program_is_one_more_of_its_machine() {
        let guest = Guest::new();
        let containers = guest.x11_socket(&For::Containers);
        assert!(containers.parent().unwrap().is_dir());
        guest.windows.of_machines(["work".to_owned()].into_iter());
        guest.windows.turn(true).unwrap();
        let socket = guest.x11_socket(&work());
        let mut program = UnixStream::connect(&socket).unwrap();
        guest.until("somebody waits", |now| now.waits == Some(1));
        assert_eq!(guest.x11.running(), [1]);
        let (shown, _stream) = guest.windows.show().unwrap();
        guest.compositor.says(Some("work"), 1);
        guest.until("it is there", |now| now.programs == 1);

        // The user quits, and the server is about to end. Who comes now is not its.
        drop(shown);
        guest.wait();
        let _next = UnixStream::connect(&socket).unwrap();
        guest.wait();
        assert_eq!(guest.x11.running(), [1, 2]);
        guest.compositor.says(Some("work"), 2);
        guest.until("a new one", |now| now.waits == Some(2));

        guest.windows.turn(false).unwrap();
        assert!(!socket.exists());
        assert_eq!(guest.x11.running(), [0; 0]);
        assert!(is_turned_away(&mut program));
    }

    #[test]
    fn with_the_way_for_wayland_comes_none_for_x11() {
        let guest = Guest::new();
        guest.windows.of_machines(["work".to_owned()].into_iter());
        guest.windows.turn(true).unwrap();
        for whose in [For::Containers, work()] {
            assert!(guest.x11_socket(&whose).exists());
            let socket = guest.socket(&whose);
            // All that a container or a machine is given with that folder.
            let there = fs::read_dir(socket.parent().unwrap()).unwrap();
            let there: Vec<_> = there.map(|entry| entry.unwrap().path()).collect();
            assert_eq!(there, [socket]);
        }
    }

    #[test]
    fn one_that_ends_is_started_again_for_a_program_and_ever_later() {
        let guest = Guest::new();
        guest.windows.turn(true).unwrap();
        let ends = || guest.compositor.0.lock().unwrap().clear();
        let _program = guest.program(&For::Containers);
        guest.until("the first", |now| now.waits == Some(1));
        let (_shown, _stream) = guest.windows.show().unwrap();
        assert!(matches!(
            guest.compositor.is_given().0,
            Handover::Programs { .. }
        ));
        // It did what it should for a while.
        guest.windows.state().started = Instant::now().checked_sub(SOON);
        ends();
        guest.until("the next", |now| now.waits == Some(2));
        let (_shown, _stream) = guest.windows.show().unwrap();
        // It is given all of it again, and does not even take the program in.
        assert!(matches!(
            guest.compositor.is_given().0,
            Handover::Programs { .. }
        ));
        assert_eq!(guest.compositor.is_given().0, Handover::Screen);
        let (mut rests, mut shown) = (Vec::new(), Vec::new());
        for number in [3, 4] {
            let since = Instant::now();
            ends();
            guest.until("one more", |now| now.waits == Some(number));
            rests.push(since.elapsed());
            shown.push(guest.windows.show().unwrap());
        }
        assert!(rests[0] >= REST && rests[1] >= 2 * REST, "{rests:?}");
        // With nobody there, nobody is asked for.
        guest.windows.state().turn_away();
        ends();
        guest.wait();
        guest.windows.state().rests = None;
        guest.wait();
        assert_eq!(guest.waits(), None);
    }

    #[test]
    fn it_has_a_part_of_the_memory() {
        let folder = tempfile::tempdir().unwrap();
        let read = |name: &str| fs::read_to_string(folder.path().join(name)).unwrap();
        let memory = |part| {
            limit(folder.path(), part, 8).unwrap();
            assert_eq!(read("pids.max"), "8");
            read("memory.max").parse::<u64>().unwrap()
        };
        let (all, half) = (memory(1), memory(2));
        assert!(half > 0 && half == all / 2);
    }

    #[test]
    fn nobody_waits_for_ever() {
        let guest = Guest::new();
        guest.windows.turn(true).unwrap();
        let mut program = guest.program(&For::Containers);
        guest.until("somebody waits", |now| now.waits == Some(1));
        // Who came to show it ends before it could.
        let (shown, _stream) = guest.windows.show().unwrap();
        drop(shown);
        assert!(is_turned_away(&mut program));
        guest.wait();
        assert_eq!(guest.waits(), None);
        assert!(!guest.compositor.runs());
        let mut program = guest.program(&For::Containers);
        guest.until("the next one", |now| now.waits == Some(2));
        guest.windows.turn(false).unwrap();
        assert_eq!(guest.waits(), None);
        assert!(is_turned_away(&mut program));
    }
}
