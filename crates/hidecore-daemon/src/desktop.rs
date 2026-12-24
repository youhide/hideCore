//! Windows of Linux programs, on Linux (ADR 0040, 3): the desktop itself listens for the
//! programs of a machine or of the containers, on a socket that the box sees.
//!
//! A desktop gives each program that reaches its own socket all that it has, which under some
//! is the screen and the keyboard. So it is asked for another listener for whom it trusts less
//! (`wp_security_context_v1`), one for each machine, which knows by it whose window it is.
//! GNOME has no such thing, and nothing to keep from programs either: its own socket gets a
//! second name in the box's folder, by which it is the same socket.
//!
//! All of it is one thread, which sleeps until the desktop comes or goes, or the user chooses
//! something else.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hidecore_core::config::DesktopConfig;
use hidecore_core::desktop::{For, NoWindows, SOCKET};
use hidecore_core::machine::Machine;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::inotify;
use wayland_client::backend::WaylandError;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols::wp::security_context::v1::client::wp_security_context_manager_v1::WpSecurityContextManagerV1 as Manager;
use wayland_protocols::wp::security_context::v1::client::wp_security_context_v1::WpSecurityContextV1 as Context;

use crate::engine::{Backend, Engine};

/// Whom the desktop is told that it deals with.
const ENGINE: &str = "io.github.youhide.hidecore";
/// What only GNOME's compositor offers, to GTK.
const GNOME: &str = "gtk_shell1";
/// How often a desktop is asked again that does not answer yet, or that ends every connection.
const TRIES: u32 = 20;
const BETWEEN: Duration = Duration::from_millis(250);
/// A desktop that was there for this long was good, however it ended.
const GOOD: Duration = Duration::from_secs(5);

/// The folder of this login, which goes with it.
fn login() -> Option<PathBuf> {
    let folder = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    (folder.is_absolute() && folder.is_dir()).then_some(folder)
}

/// Where the box has the sockets from. It is beside the desktop's own, which can only have a
/// second name there.
pub fn folder() -> Option<PathBuf> {
    Some(login()?.join("hidecore/windows"))
}

/// Has the sockets there for as long as the daemon runs, for the containers and for the
/// machines that may open windows.
pub fn keep<B: Backend>(engine: &Arc<Engine<B>>, config: &DesktopConfig) {
    if !config.windows {
        return;
    }
    let (Some(login), Some(all)) = (login(), folder()) else {
        engine.note_no_windows(Some(NoWindows::NoPlace));
        return;
    };
    let started = empty(&all).and_then(|()| Ok((io::pipe()?, watch(&login)?)));
    let ((woken, wake), comes) = match started {
        Ok(started) => started,
        Err(error) => {
            let error = error.to_string();
            engine.note_no_windows(Some(NoWindows::Failed { error }));
            return;
        }
    };
    let wanted = Arc::new(Mutex::new(vec![For::Containers]));
    let keeper = Keeper {
        login,
        all,
        without_limits: config.without_limits,
        wanted: wanted.clone(),
        woken: woken.into(),
        comes,
        between: BETWEEN,
    };
    let told = engine.clone();
    std::thread::spawn(move || {
        if let Err(error) = keeper.run(&|now| told.note_no_windows(now)) {
            log!("windows of Linux programs: {error}");
            let error = error.to_string();
            told.note_no_windows(Some(NoWindows::Failed { error }));
        }
    });
    let mut machines = engine.machines();
    tokio::spawn(async move {
        loop {
            let now = who(&machines.borrow_and_update());
            let before = {
                let mut wanted = wanted.lock().expect("never poisoned");
                std::mem::replace(&mut *wanted, now.clone())
            };
            // The thread may have ended, and said so.
            if before != now && io::Write::write_all(&mut &wake, b".").is_err() {
                return;
            }
            if machines.changed().await.is_err() {
                return;
            }
        }
    });
}

/// Who gets a socket.
fn who(machines: &[Machine]) -> Vec<For> {
    let allowed = machines.iter().filter(|machine| machine.choices.windows);
    let machines = allowed.map(|machine| For::Machine(machine.name.clone()));
    std::iter::once(For::Containers).chain(machines).collect()
}

/// Makes the folder new: the sockets of a daemon that is gone lead nowhere.
fn empty(all: &Path) -> io::Result<()> {
    match fs::remove_dir_all(all) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(all)
}

/// Tells of sockets that are made in `login`.
fn watch(login: &Path) -> io::Result<OwnedFd> {
    let watch = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
    let made = inotify::WatchFlags::CREATE | inotify::WatchFlags::MOVED_TO;
    inotify::add_watch(&watch, login, made)?;
    Ok(watch)
}

struct Keeper {
    login: PathBuf,
    all: PathBuf,
    without_limits: bool,
    wanted: Arc<Mutex<Vec<For>>>,
    woken: OwnedFd,
    comes: OwnedFd,
    /// Between two tries.
    between: Duration,
}

/// How serving a desktop ended.
enum End {
    /// The daemon ends.
    Daemon,
    /// The desktop went, and had been good.
    Gone,
    /// No program could have a window, or not for long, and why.
    Failed(String),
}

impl Keeper {
    fn run(&self, tell: &dyn Fn(Option<NoWindows>)) -> io::Result<()> {
        // One that has just come may not answer yet. One that never will is left alone, until
        // another comes or the user chooses something else.
        let mut tries = TRIES;
        loop {
            let why = match self.find() {
                Ok(desktop) => match self.serve(desktop, tell)? {
                    End::Daemon => return Ok(()),
                    End::Gone => {
                        tries = TRIES;
                        continue;
                    }
                    End::Failed(error) => NoWindows::Failed { error },
                },
                Err(why) => why,
            };
            tell(Some(why));
            let wait = (tries > 0).then_some(self.between);
            tries = tries.saturating_sub(1);
            let mut fds = [
                PollFd::new(&self.comes, PollFlags::IN),
                PollFd::new(&self.woken, PollFlags::IN),
            ];
            wait_for(&mut fds, wait)?;
            if self.has_come()? {
                tries = TRIES;
            }
            if fds_ready(&fds[1]) {
                if !self.is_wanted()? {
                    return Ok(());
                }
                tries = TRIES;
            }
        }
    }

    /// Takes what was written to wake the thread. `false` once the daemon ends.
    fn is_wanted(&self) -> io::Result<bool> {
        Ok(rustix::io::read(&self.woken, &mut [0; 64])? > 0)
    }

    /// Whether a desktop's socket was made since this was asked last.
    fn has_come(&self) -> io::Result<bool> {
        let mut found = false;
        let mut buffer = [std::mem::MaybeUninit::uninit(); 4096];
        let mut events = inotify::Reader::new(&self.comes, &mut buffer);
        loop {
            match events.next() {
                Ok(event) => {
                    let name = event.file_name().map(|name| name.to_string_lossy());
                    found |= name.is_some_and(|name| is_desktop(&name));
                }
                Err(rustix::io::Errno::AGAIN) => return Ok(found),
                Err(rustix::io::Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// The first desktop here that programs can have windows on, or why there is none.
    fn find(&self) -> Result<Desktop, NoWindows> {
        let mut why = NoWindows::NoDesktop;
        for socket in sockets(&self.login) {
            match Desktop::at(&socket, self.without_limits) {
                Ok(desktop) => return Ok(desktop),
                // What answers says more than what does not.
                Err(NoWindows::NoDesktop) => {}
                Err(other) => why = other,
            }
        }
        Err(why)
    }

    /// Has the sockets there until the desktop goes, or the daemon ends.
    fn serve(&self, mut desktop: Desktop, tell: &dyn Fn(Option<NoWindows>)) -> io::Result<End> {
        let mut open: BTreeMap<For, Listener> = BTreeMap::new();
        let begun = Instant::now();
        let ended = |why: String| {
            if begun.elapsed() < GOOD {
                End::Failed(why)
            } else {
                End::Gone
            }
        };
        loop {
            let mut failed = None;
            let wanted = self.wanted.lock().expect("never poisoned").clone();
            open.retain(|one, _| wanted.contains(one));
            for one in wanted {
                if open.contains_key(&one) {
                    continue;
                }
                match desktop.listen(&one, &one.folder(&self.all)) {
                    Ok(listener) => {
                        open.insert(one, listener);
                    }
                    Err(error) => {
                        log!("windows for {one:?}: {error}");
                        // The connection is of no use after an error of its own.
                        if desktop.is_gone() {
                            return Ok(ended(error.to_string()));
                        }
                        failed = Some(error.to_string());
                    }
                }
            }
            match failed {
                Some(error) if open.is_empty() => return Ok(End::Failed(error)),
                _ => tell(None),
            }
            loop {
                let connection = desktop.connection.as_fd().try_clone_to_owned()?;
                let mut fds = [
                    PollFd::new(&connection, PollFlags::IN),
                    PollFd::new(&self.woken, PollFlags::IN),
                ];
                wait_for(&mut fds, None)?;
                let (said, chosen) = (fds_ready(&fds[0]), fds_ready(&fds[1]));
                if chosen && !self.is_wanted()? {
                    return Ok(End::Daemon);
                }
                if said && !desktop.hear() {
                    return Ok(ended("the desktop ended the connection".into()));
                }
                if chosen {
                    break;
                }
            }
        }
    }
}

fn wait_for(fds: &mut [PollFd<'_>], time: Option<Duration>) -> io::Result<()> {
    let time = time.map(|time| time.try_into().expect("short"));
    match poll(fds, time.as_ref()) {
        Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn fds_ready(fd: &PollFd<'_>) -> bool {
    !fd.revents().is_empty()
}

/// Whether a file in the login's folder is a desktop's socket, and not its lock.
fn is_desktop(name: &str) -> bool {
    let number = name.strip_prefix("wayland-");
    number.is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
}

/// The sockets in the login's folder: the one that this program was told of first, and then
/// the others in order.
fn sockets(login: &Path) -> Vec<PathBuf> {
    let told = std::env::var_os("WAYLAND_DISPLAY").map(|name| login.join(name));
    let mut found: Vec<PathBuf> = fs::read_dir(login)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|file| is_desktop(&file.file_name().to_string_lossy()))
        .map(|file| file.path())
        .collect();
    found.sort();
    found.retain(|path| Some(path) != told.as_ref());
    told.into_iter()
        .chain(found)
        .filter(|path| fs::metadata(path).is_ok_and(|file| file.file_type().is_socket()))
        .collect()
}

/// How a desktop can be reached by programs.
#[derive(Debug, PartialEq, Eq)]
enum Way {
    /// By listeners for whom it trusts less.
    Less,
    /// By its own socket.
    Its,
}

/// The way for a desktop that offers `globals`.
fn way(globals: &[String], without_limits: bool) -> Option<Way> {
    let has = |name: &str| globals.iter().any(|global| global == name);
    if has("wp_security_context_manager_v1") {
        return Some(Way::Less);
    }
    (has(GNOME) || without_limits).then_some(Way::Its)
}

struct State;

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(State: Manager);
delegate_noop!(State: Context);

/// A desktop that answers. While it does, the listeners are good.
struct Desktop {
    connection: Connection,
    queue: EventQueue<State>,
    /// `None`: programs get its own socket.
    manager: Option<Manager>,
    socket: PathBuf,
}

impl Desktop {
    fn at(socket: &Path, without_limits: bool) -> Result<Self, NoWindows> {
        let no_desktop = |_| NoWindows::NoDesktop;
        let stream = UnixStream::connect(socket).map_err(no_desktop)?;
        let connection = Connection::from_socket(stream).map_err(|_| NoWindows::NoDesktop)?;
        let (globals, queue) =
            registry_queue_init::<State>(&connection).map_err(|_| NoWindows::NoDesktop)?;
        let names = globals.contents().with_list(|list| {
            let names = list.iter().map(|global| global.interface.clone());
            names.collect::<Vec<_>>()
        });
        let manager = match way(&names, without_limits).ok_or(NoWindows::NoLimits)? {
            Way::Its => None,
            Way::Less => {
                let manager = globals.bind(&queue.handle(), 1..=1, ());
                Some(manager.map_err(|error| NoWindows::Failed {
                    error: error.to_string(),
                })?)
            }
        };
        log!(
            "windows of Linux programs: on {}, {}",
            socket.display(),
            match &manager {
                Some(_) => "with less than its own programs have",
                None => "by its own socket",
            }
        );
        Ok(Self {
            connection,
            queue,
            manager,
            socket: socket.to_owned(),
        })
    }

    /// Has programs that find the socket in `folder` reach it.
    fn listen(&mut self, whom: &For, folder: &Path) -> io::Result<Listener> {
        fs::create_dir_all(folder)?;
        let place = folder.join(SOCKET);
        forget(&place)?;
        let all = fs::Permissions::from_mode(0o666);
        let Some(manager) = &self.manager else {
            // Only this user gets as far as the folder of the login: it is for those that the
            // user's own range of IDs has in a machine.
            fs::set_permissions(&self.socket, all)?;
            fs::hard_link(&self.socket, &place)?;
            return Ok(Listener { place, _open: None });
        };
        // The name of a machine may be too long for the address of a socket.
        let inside = fs::File::open(folder)?;
        let address = format!("/proc/self/fd/{}/{SOCKET}", inside.as_raw_fd());
        let socket = UnixListener::bind(address)?;
        let (theirs, ours) = io::pipe()?;
        let listener = Listener {
            place,
            _open: Some(ours),
        };
        fs::set_permissions(&listener.place, all)?;
        let handle = self.queue.handle();
        let context = manager.create_listener(socket.as_fd(), theirs.as_fd(), &handle, ());
        let (app, instance) = match whom {
            For::Containers => ("containers".to_owned(), "containers".to_owned()),
            For::Machine(name) => (name.clone(), format!("machine-{name}")),
        };
        context.set_sandbox_engine(ENGINE.into());
        context.set_app_id(app);
        context.set_instance_id(instance);
        context.commit();
        context.destroy();
        self.queue.roundtrip(&mut State).map_err(io::Error::other)?;
        Ok(listener)
    }

    /// Takes what it said, which is of no interest. Whether it is still there.
    fn hear(&mut self) -> bool {
        if let Some(read) = self.queue.prepare_read() {
            match read.read() {
                Ok(_) => {}
                Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => return false,
            }
        }
        self.queue.dispatch_pending(&mut State).is_ok() && !self.is_gone()
    }

    fn is_gone(&self) -> bool {
        self.connection.protocol_error().is_some() || self.queue.flush().is_err()
    }
}

/// A socket in the box that leads to the desktop until this is dropped. Who has a window by
/// then keeps it.
struct Listener {
    place: PathBuf,
    /// The desktop listens for as long as this is open.
    _open: Option<io::PipeWriter>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Err(error) = forget(&self.place) {
            log!("{}: {error}", self.place.display());
        }
    }
}

fn forget(place: &Path) -> io::Result<()> {
    match fs::remove_file(place) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    #[test]
    fn a_desktops_socket_and_not_its_lock() {
        assert!(is_desktop("wayland-0"));
        assert!(is_desktop("wayland-12"));
        for name in ["wayland-0.lock", "wayland-", "wayland-x", "bus", "hidecore"] {
            assert!(!is_desktop(name), "{name}");
        }
    }

    #[test]
    fn the_desktop_is_asked_for_as_little_as_it_can_give() {
        let offers = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        let kde: Vec<String> = offers(&["wl_compositor", "wp_security_context_manager_v1"]);
        assert_eq!(way(&kde, false), Some(Way::Less));
        assert_eq!(way(&kde, true), Some(Way::Less), "whatever is allowed");
        let gnome: Vec<String> = offers(&["wl_compositor", "gtk_shell1"]);
        assert_eq!(way(&gnome, false), Some(Way::Its));
        let other: Vec<String> = offers(&["wl_compositor", "zwlr_screencopy_manager_v1"]);
        assert_eq!(way(&other, false), None);
        assert_eq!(way(&other, true), Some(Way::Its));
    }

    #[test]
    fn a_machine_has_a_socket_if_it_may() {
        let machine = |name: &str, windows| {
            let text = format!(
                r#"{{"name":"{name}","distro":"ubuntu","release":"26.04","running":true,
                    "choices":{{"windows":{windows}}}}}"#
            );
            serde_json::from_str::<Machine>(&text).unwrap()
        };
        let machines = [machine("dev", true), machine("old", false)];
        let dev = For::Machine("dev".into());
        assert_eq!(who(&machines), [For::Containers, dev]);
    }

    #[test]
    fn the_second_name_of_a_socket_leads_to_it() {
        let login = tempfile::tempdir().unwrap();
        let its = login.path().join("wayland-0");
        let desktop = UnixListener::bind(&its).unwrap();
        let place = login.path().join("second");
        fs::hard_link(&its, &place).unwrap();
        assert_eq!(sockets(login.path()).last(), Some(&its));
        UnixStream::connect(&place).unwrap();
        desktop.accept().unwrap();
        drop(Listener { place, _open: None });
        assert!(its.exists());
    }

    /// Answers a program as a desktop that has something for less trusted ones, and ends the
    /// connection with an error as soon as it is asked for that.
    fn refuse(mut program: UnixStream) {
        const DISPLAY: u32 = 1;
        /// Something of its own went wrong.
        const ERROR: u32 = 3;
        let message = |object: u32, opcode: u32, words: &[u8]| {
            let size = 8 + words.len() as u32;
            let mut all = object.to_ne_bytes().to_vec();
            all.extend((size << 16 | opcode).to_ne_bytes());
            all.extend(words);
            all
        };
        let text = |text: &str| {
            let mut all = (text.len() as u32 + 1).to_ne_bytes().to_vec();
            all.extend(text.as_bytes());
            all.resize(4 + (text.len() + 4) / 4 * 4, 0);
            all
        };
        let number = |bytes: &[u8]| u32::from_ne_bytes(bytes.try_into().unwrap());
        // It asks for the list of what there is, and to be told when that is all.
        let mut asked = [0; 24];
        io::Read::read_exact(&mut program, &mut asked).unwrap();
        let (registry, all) = (number(&asked[8..12]), number(&asked[20..]));
        let mut offer = 1_u32.to_ne_bytes().to_vec();
        offer.extend(text("wp_security_context_manager_v1"));
        offer.extend(1_u32.to_ne_bytes());
        let mut answer = message(registry, 0, &offer);
        answer.extend(message(all, 0, &[0; 4]));
        io::Write::write_all(&mut program, &answer).unwrap();
        // Whatever it wants of it.
        let _ = io::Read::read(&mut program, &mut [0; 4096]).unwrap();
        let mut error = DISPLAY.to_ne_bytes().to_vec();
        error.extend(ERROR.to_ne_bytes());
        error.extend(text("not for you"));
        io::Write::write_all(&mut program, &message(DISPLAY, 0, &error)).unwrap();
        // It reads that before it sees the end.
        let _ = io::Read::read_to_end(&mut program, &mut Vec::new());
    }

    #[test]
    fn a_desktop_that_refuses_is_not_asked_for_ever() {
        let login = tempfile::tempdir().unwrap();
        let asked = Arc::new(AtomicU32::new(0));
        let desktop = |name: &str| {
            let socket = UnixListener::bind(login.path().join(name)).unwrap();
            let asked = asked.clone();
            std::thread::spawn(move || {
                for program in socket.incoming() {
                    asked.fetch_add(1, Ordering::SeqCst);
                    refuse(program.unwrap());
                }
            });
        };
        desktop("wayland-0");
        let (woken, mut wake) = io::pipe().unwrap();
        let keeper = Keeper {
            comes: watch(login.path()).unwrap(),
            login: login.path().to_owned(),
            all: login.path().join("windows"),
            without_limits: false,
            wanted: Arc::new(Mutex::new(vec![For::Containers])),
            woken: woken.into(),
            between: Duration::from_millis(2),
        };
        let (told, now) = std::sync::mpsc::channel();
        let keeping = std::thread::spawn(move || keeper.run(&|state| told.send(state).unwrap()));
        // How often it was asked, once it is left alone.
        let rest = || {
            let mut before = u32::MAX;
            loop {
                std::thread::sleep(Duration::from_millis(500));
                let times = asked.load(Ordering::SeqCst);
                if times == before {
                    return times;
                }
                before = times;
            }
        };
        let round = TRIES + 1;
        assert_eq!(rest(), round);
        let failed = |state| match state {
            Some(NoWindows::Failed { error }) => error,
            other => panic!("{other:?}"),
        };
        let words = now.try_iter().map(failed).last().unwrap();
        // Built together with the app, it speaks Wayland with a C library, which has no words.
        let without = "Protocol error 3 on object wl_display@1";
        assert!(
            words.contains("not for you") || words.ends_with(without),
            "{words}"
        );
        // The user chooses something else.
        io::Write::write_all(&mut wake, b".").unwrap();
        assert_eq!(rest(), 2 * round);
        // Another desktop comes: both are there, and the first is the one that is asked.
        desktop("wayland-1");
        assert_eq!(rest(), 3 * round);
        drop(wake);
        keeping.join().unwrap().unwrap();
    }

    /// With a desktop of its own, which `DESKTOP` starts, as `kwin_wayland --virtual`: once,
    /// and again after it has ended. `scripts/check-desktop.sh` runs it under several.
    #[test]
    #[ignore = "needs a compositor"]
    fn a_desktop_comes_and_goes() {
        let start = std::env::var("DESKTOP").expect("what starts a desktop");
        let start = || {
            let mut words = start.split_whitespace();
            let mut command = std::process::Command::new(words.next().unwrap());
            command.args(words).spawn().unwrap()
        };
        let login = login().unwrap();
        let all = login.join("hidecore/windows");
        empty(&all).unwrap();
        // The longest that a machine can have.
        let machine = For::Machine("m".repeat(63));
        let wanted = Arc::new(Mutex::new(vec![For::Containers, machine.clone()]));
        let (woken, mut wake) = io::pipe().unwrap();
        let keeper = Keeper {
            comes: watch(&login).unwrap(),
            login,
            all: all.clone(),
            without_limits: false,
            wanted: wanted.clone(),
            woken: woken.into(),
            between: BETWEEN,
        };
        let now = Arc::new(Mutex::new(None));
        let told = now.clone();
        std::thread::spawn(move || keeper.run(&|state| *told.lock().unwrap() = Some(state)));
        let until = |what: &str, is: &dyn Fn() -> bool| {
            for _ in 0..200 {
                if is() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            panic!("not {what}: {:?}", now.lock().unwrap());
        };
        let state = || now.lock().unwrap().clone();
        let place = |whom: &For| whom.folder(&all).join(SOCKET);
        // As a program does, by a path that is not too long.
        let offered = |whom: &For| -> Option<Vec<String>> {
            let folder = fs::File::open(whom.folder(&all)).ok()?;
            let path = format!("/proc/self/fd/{}/{SOCKET}", folder.as_raw_fd());
            let connection = Connection::from_socket(UnixStream::connect(path).ok()?).ok()?;
            let (globals, _queue) = registry_queue_init::<State>(&connection).ok()?;
            let names = |list: &[wayland_client::globals::Global]| {
                list.iter().map(|one| one.interface.clone()).collect()
            };
            Some(globals.contents().with_list(names))
        };
        until("told of none", &|| {
            state() == Some(Some(NoWindows::NoDesktop))
        });
        for _ in 0..2 {
            let mut desktop = start();
            until("a desktop", &|| state() == Some(None));
            until("a socket for both", &|| {
                place(&For::Containers).exists() && place(&machine).exists()
            });
            for whom in [&For::Containers, &machine] {
                let offers = offered(whom).expect("it answers");
                assert!(offers.iter().any(|one| one == "xdg_wm_base"), "{offers:?}");
                for never in [
                    "wp_security_context_manager_v1",
                    "zwlr_screencopy_manager_v1",
                    "zwp_virtual_keyboard_manager_v1",
                    "zkde_screencast_unstable_v1",
                    "org_kde_kwin_fake_input",
                ] {
                    assert!(!offers.iter().any(|one| one == never), "{never}");
                }
            }
            let choose = |now: Vec<For>, wake: &mut io::PipeWriter| {
                *wanted.lock().unwrap() = now;
                io::Write::write_all(wake, b".").unwrap();
            };
            choose(vec![For::Containers], &mut wake);
            until("without the machine", &|| !place(&machine).exists());
            assert!(offered(&For::Containers).is_some());
            choose(vec![For::Containers, machine.clone()], &mut wake);
            until("with it again", &|| offered(&machine).is_some());
            desktop.kill().unwrap();
            desktop.wait().unwrap();
            until("gone", &|| state() == Some(Some(NoWindows::NoDesktop)));
            assert!(!place(&For::Containers).exists());
        }
    }
}
