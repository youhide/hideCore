//! X11 programs (ADR 0040, 6): the socket that they find, and the X server behind it, which
//! runs only while there is a program for it.
//!
//! An X server and what turns its windows into Wayland ones are one more program that comes in by
//! the Wayland socket of the same machine. So all that [`crate::windows`] does for programs, it does for them.

use std::collections::BTreeMap;
use std::ffi::CString;
use std::fs;
use std::io::{self, Read};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use hidecore_core::desktop::{For, X11_PLACE, X11_SOCKET};
use hidecore_guest::root::Root;
use hidecore_guest::{seal, sys};
use rustix::event::{EventfdFlags, PollFd, PollFlags, eventfd, poll};
use rustix::fs::{Mode, OFlags, fchmod, mkdirat, openat, readlinkat, symlinkat};
use rustix::io::{Errno, FdFlags};
use rustix::mount::{MountFlags, UnmountFlags, mount, unmount};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with};
use rustix::process::{Gid, Uid};
use rustix::thread::{set_thread_res_gid, set_thread_res_uid};

use crate::environment::{kill_cgroup, remove_cgroup};
use crate::init::{AGENT, X11};
use crate::reaper::{Exit, reaper};
use crate::windows::make_folder;

/// What the X server and the satellite are in the base image, and the user that they are, whom
/// nobody else is.
const PROGRAMS: &str = "/usr/libexec/x11/bin";
const SATELLITE: &str = "/usr/libexec/x11/xwayland-satellite";
const USER: u32 = 60_991;

/// The folder for each one's few files, which it sees as `/mnt`. What it needs is much less.
const FILES: &str = "/run/x11";
const ROOM: &str = "size=4m,mode=0700,uid=60991,gid=60991";

/// The server ends itself three seconds after its last program (`guest/x11/bin/Xwayland`). One
/// that ends sooner than that had none.
const LEAST: Duration = Duration::from_secs(3);

/// Runs X servers, or stands in for them.
pub trait Runs: Send + Sync {
    /// Starts one that takes the programs at `door`, and has `way` to the compositor.
    fn start(&self, number: u64, door: OwnedFd, way: OwnedFd) -> io::Result<Receiver<Exit>>;
    /// Ends it if it still runs, and leaves nothing of it.
    fn end(&self, number: u64) -> io::Result<()>;
}

pub struct Servers {
    /// With all the sockets, in a folder for each machine and one for the containers.
    folder: PathBuf,
    runs: Box<dyn Runs>,
    state: Mutex<State>,
    /// Has the thread look again at what it waits for.
    changed: OwnedFd,
}

#[derive(Default)]
struct State {
    /// There is a thread that sees to the sockets.
    is_watched: bool,
    doors: BTreeMap<For, Door>,
    servers: BTreeMap<u64, Server>,
    last: u64,
}

struct Door {
    /// The socket for the Wayland programs of the same.
    wayland: PathBuf,
    socket: Arc<UnixListener>,
    /// Who takes the programs that come to it.
    server: Option<u64>,
}

struct Server {
    whose: For,
    since: Instant,
}

impl Servers {
    pub fn new() -> io::Result<Self> {
        Self::with(PathBuf::from(X11), Box::new(Alone))
    }

    pub fn with(folder: PathBuf, runs: Box<dyn Runs>) -> io::Result<Self> {
        Ok(Self {
            folder,
            runs,
            state: Mutex::default(),
            changed: eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?,
        })
    }

    /// Makes the folder for the sockets, with that of the containers. Before anything starts that
    /// has it mounted.
    pub fn prepare(&self) -> io::Result<()> {
        make_folder(&self.folder)?;
        make_folder(&For::Containers.folder(&self.folder))
    }

    /// Has a socket for X11 programs. Their server uses the one at `wayland`.
    pub fn open(self: &Arc<Self>, whose: &For, wayland: &Path) -> io::Result<()> {
        let mut state = self.state();
        if !state.is_watched {
            let servers = self.clone();
            let thread = std::thread::Builder::new().name("x11".into());
            thread.spawn(move || servers.look())?;
            state.is_watched = true;
        }
        let door = Door {
            wayland: wayland.to_owned(),
            socket: Arc::new(put_up(&whose.folder(&self.folder))?),
            server: None,
        };
        state.doors.insert(whose.clone(), door);
        self.look_again();
        Ok(())
    }

    /// Takes the socket away, and ends the X servers behind it.
    pub fn close(&self, whose: &For) {
        let mut state = self.state();
        state.doors.remove(whose);
        let path = whose.folder(&self.folder).join(X11_SOCKET);
        if let Err(error) = fs::remove_file(&path)
            && error.kind() != io::ErrorKind::NotFound
        {
            log!("{}: {error}", path.display());
        }
        let theirs = |_: &u64, server: &mut Server| server.whose == *whose;
        let ended: Vec<_> = state.servers.extract_if(.., theirs).collect();
        for (number, _) in ended {
            self.end(number);
        }
        self.look_again();
    }

    /// Who showed the windows is gone. The programs that are there keep their X servers, and the
    /// next ones get another: only then it is noticed that somebody came.
    pub fn renew(&self) {
        let mut state = self.state();
        let served = state.doors.iter_mut();
        for (whose, door) in served.filter(|(_, door)| door.server.is_some()) {
            match put_up(&whose.folder(&self.folder)) {
                Ok(socket) => {
                    door.socket = Arc::new(socket);
                    door.server = None;
                }
                Err(error) => log!("X11 programs: {error}"),
            }
        }
        self.look_again();
    }

    /// Whoever waits hears that nobody comes.
    pub fn turn_away(&self) {
        for door in self.state().doors.values() {
            door.turn_away();
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("never poisoned")
    }

    fn look_again(&self) {
        // It cannot be full: the thread empties it.
        let _ = rustix::io::write(&self.changed, &1u64.to_ne_bytes());
    }

    fn end(&self, number: u64) {
        if let Err(error) = self.runs.end(number) {
            log!("the X server {number}: {error}");
        }
    }

    /// Sees who comes to a socket that has no X server.
    fn look(self: &Arc<Self>) {
        loop {
            let doors: Vec<_> = {
                let state = self.state();
                let free = state.doors.iter().filter(|(_, door)| door.server.is_none());
                free.map(|(whose, door)| (whose.clone(), door.socket.clone()))
                    .collect()
            };
            let mut all = vec![PollFd::new(&self.changed, PollFlags::IN)];
            all.extend(
                doors
                    .iter()
                    .map(|(_, door)| PollFd::new(door, PollFlags::IN)),
            );
            match poll(&mut all, None) {
                Ok(_) | Err(Errno::INTR) => {}
                Err(error) => {
                    log!("X11 programs: {error}");
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
            if !all[0].revents().is_empty() {
                let _ = rustix::io::read(&self.changed, &mut [0; 8]);
            }
            let mut state = self.state();
            for ((whose, socket), poll) in doors.iter().zip(&all[1..]) {
                // It may be another one by now.
                let is_same = |door: &Door| Arc::ptr_eq(&door.socket, socket);
                if poll.revents().is_empty() || !state.doors.get(whose).is_some_and(is_same) {
                    continue;
                }
                if let Err(error) = self.start(&mut state, whose) {
                    log!("X11 programs of {}: {error}", name(whose));
                    state.doors[whose].turn_away();
                }
            }
        }
    }

    fn start(self: &Arc<Self>, state: &mut State, whose: &For) -> io::Result<()> {
        state.last += 1;
        let number = state.last;
        let door = state.doors.get_mut(whose).expect("somebody came to it");
        let way = way_in(&door.wayland)?;
        let begun = self
            .runs
            .start(number, door.socket.try_clone()?.into(), way)
            .and_then(|exit| {
                let servers = self.clone();
                let thread = std::thread::Builder::new().name("x11 server".into());
                thread.spawn(move || {
                    let exit = exit.recv();
                    servers.ended(number, exit.ok());
                })
            });
        if let Err(error) = begun {
            self.end(number);
            return Err(error);
        }
        door.server = Some(number);
        let server = Server {
            whose: whose.clone(),
            since: Instant::now(),
        };
        state.servers.insert(number, server);
        Ok(())
    }

    fn ended(&self, number: u64, exit: Option<Exit>) {
        let mut state = self.state();
        // Not one that was ended from here.
        let Some(server) = state.servers.remove(&number) else {
            return;
        };
        self.end(number);
        if let Some(door) = state.doors.get_mut(&server.whose)
            && door.server == Some(number)
        {
            door.server = None;
            // The next one would do no better, and who waits would wait for ever.
            if server.since.elapsed() < LEAST {
                let why = exit.map_or("an unknown end".to_owned(), |exit| exit.to_string());
                log!(
                    "the X server of {} ended as soon as it began ({why})",
                    name(&server.whose)
                );
                door.turn_away();
            }
        }
        self.look_again();
    }
}

impl Door {
    fn turn_away(&self) {
        while self.socket.accept().is_ok() {}
    }
}

fn name(whose: &For) -> &str {
    match whose {
        For::Containers => "the containers",
        For::Machine(name) => name,
    }
}

/// A new socket, in the place of the one that is there.
fn put_up(folder: &Path) -> io::Result<UnixListener> {
    make_folder(folder)?;
    let (path, new) = (folder.join(X11_SOCKET), folder.join("new"));
    let _ = fs::remove_file(&new);
    let socket = UnixListener::bind(&new)?;
    socket.set_nonblocking(true)?;
    // Any user of the machine, as for Wayland.
    fs::set_permissions(&new, fs::Permissions::from_mode(0o666))?;
    fs::rename(&new, &path)?;
    Ok(socket)
}

/// Connects to the compositor's socket. With too many waiting there it fails: nobody may hold up
/// the thread that sees to all machines.
fn way_in(path: &Path) -> io::Result<OwnedFd> {
    let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
    let way = socket_with(AddressFamily::UNIX, SocketType::STREAM, flags, None)?;
    connect(&way, &SocketAddrUnix::new(path)?)?;
    Ok(way)
}

/// Has the socket of the machine with this root where every X11 library looks. Says whether it is
/// there: what is in its place is the machine's own, and stays. `owner` is the machine's root.
pub fn link(root: &Root, owner: u32) -> io::Result<bool> {
    // A machine's files take in nothing of who is nobody there, as the agent is. So a thread that
    // ends with this is its root, and can do no more than that one.
    let as_root = || {
        let (user, group) = (Uid::from_raw(owner), Gid::from_raw(owner));
        set_thread_res_gid(group, group, group)?;
        set_thread_res_uid(user, user, user)?;
        link_as_root(root)
    };
    std::thread::scope(|scope| scope.spawn(as_root).join().expect("it does not panic"))
}

fn link_as_root(root: &Root) -> io::Result<bool> {
    let target = format!("{X11_PLACE}/{X11_SOCKET}");
    let temporary = root.open("/tmp", OFlags::PATH | OFlags::DIRECTORY, Mode::empty())?;
    const NAME: &str = ".X11-unix";
    let is_new = match mkdirat(&temporary, NAME, Mode::from_raw_mode(0o755)) {
        Ok(()) => true,
        Err(Errno::EXIST) => false,
        Err(error) => return Err(error.into()),
    };
    // Any user of the machine can put a link there that leads elsewhere.
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let folder = openat(&temporary, NAME, flags, Mode::empty())?;
    if is_new {
        fchmod(&folder, Mode::from_raw_mode(0o1777))?;
    }
    match readlinkat(&folder, X11_SOCKET, Vec::new()) {
        Ok(there) => Ok(there.as_bytes() == target.as_bytes()),
        Err(Errno::NOENT) => {
            symlinkat(&target, &folder, X11_SOCKET)?;
            Ok(true)
        }
        // Not a link.
        Err(Errno::INVAL) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// The X server of the base image, which sees nothing of the VM but that.
struct Alone;

impl Alone {
    fn cgroup(number: u64) -> PathBuf {
        PathBuf::from(format!("/sys/fs/cgroup/x11-{number}"))
    }

    fn files(number: u64) -> PathBuf {
        Path::new(FILES).join(number.to_string())
    }
}

impl Runs for Alone {
    fn start(&self, number: u64, door: OwnedFd, way: OwnedFd) -> io::Result<Receiver<Exit>> {
        let (cgroup, files) = (Self::cgroup(number), Self::files(number));
        fs::create_dir_all(&cgroup)?;
        crate::windows::limit(&cgroup, 4, 64)?;
        fs::create_dir_all(&files)?;
        let flags = MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC;
        mount(
            "tmpfs",
            &files,
            "tmpfs",
            flags,
            &*CString::new(ROOM).expect("no null"),
        )?;
        let mut command = Command::new(AGENT);
        command.arg("x11").arg(&cgroup).arg(&files).env_clear();
        command.stdin(door).stdout(way);
        Ok(reaper().spawn(&mut command)?.exit)
    }

    fn end(&self, number: u64) -> io::Result<()> {
        let (cgroup, files) = (Self::cgroup(number), Self::files(number));
        kill_cgroup(&cgroup)?;
        remove_cgroup(&cgroup)?;
        if files.exists() {
            // It was not mounted if the start failed before.
            let _ = unmount(&files, UnmountFlags::DETACH);
            fs::remove_dir(&files)?;
        }
        Ok(())
    }
}

/// How much of what they say is looked at.
const SAID: u64 = 4096;

/// `CAP_SETGID` and `CAP_SETUID`, to become its user. With that they are gone.
const RIGHTS: [u32; 2] = [6, 7];

/// `hidecore-guest x11 CGROUP FILES`: runs an X server with nothing but its files. Its standard
/// input is the socket for programs, and its output the way to the compositor.
pub fn outside(args: &[String]) -> io::Result<u8> {
    let [cgroup, files] = args else {
        return Err(io::Error::other("x11 CGROUP FILES"));
    };
    // Before there is anything of the server's.
    fs::write(Path::new(cgroup).join("cgroup.procs"), "0")?;
    let filter = seal::against_leaving_with_sockets();
    let alone = sys::Alone {
        system: c"/",
        folder: &CString::new(files.as_str())?,
        writes: true,
        program: &CString::new(AGENT)?,
        args: &[c"hidecore-guest".to_owned(), c"x11-inside".to_owned()],
        rights: &RIGHTS,
        filter: &filter,
    };
    let (end, ends) = io::pipe()?;
    let (mut said, errors) = io::pipe()?;
    let (input, output) = (io::stdin(), io::stdout());
    let stdio = [input.as_fd(), output.as_fd(), errors.as_fd()];
    let since = Instant::now();
    sys::alone(&alone, stdio, ends.as_fd())?;
    drop((errors, ends));
    // A stranger's program could write without an end, and our log is the computer's.
    let mut start = Vec::new();
    said.by_ref().take(SAID).read_to_end(&mut start)?;
    io::copy(&mut said, &mut io::sink())?;
    let code = sys::how_it_ended(end)?;
    // The end of the X server is always an error to the satellite.
    if since.elapsed() < LEAST {
        for line in String::from_utf8_lossy(&start).lines() {
            log!("the X server: {}", line.escape_debug());
        }
    }
    Ok(u8::try_from(code).unwrap_or(1))
}

/// The same, where it sees only that: becomes nobody, and then the satellite, which starts the
/// X server.
pub fn inside() -> io::Result<u8> {
    sys::become_user(USER)?;
    rustix::thread::set_no_new_privs(true)?;
    // They keep the numbers that they have here.
    let kept = |file: std::os::fd::BorrowedFd<'_>| -> io::Result<OwnedFd> {
        let file = rustix::io::fcntl_dupfd_cloexec(file, 3)?;
        rustix::io::fcntl_setfd(&file, FdFlags::empty())?;
        Ok(file)
    };
    let door = kept(io::stdin().as_fd())?;
    let way = kept(io::stdout().as_fd())?;
    let number = |file: &OwnedFd| std::os::fd::AsRawFd::as_raw_fd(file).to_string();
    let errors = || io::stderr().as_fd().try_clone_to_owned();
    let mut command = Command::new(SATELLITE);
    // Whoever comes to the socket may: it is where only those find it who are meant.
    command.args([":0", "-ac", "-listenfd", &number(&door)]);
    command
        .env_clear()
        .env("PATH", format!("{PROGRAMS}:/bin"))
        .env("XDG_RUNTIME_DIR", "/mnt")
        .env("WAYLAND_SOCKET", number(&way))
        .env("RUST_LOG", "error")
        .stdin(Stdio::from(errors()?))
        .stdout(Stdio::from(errors()?));
    Err(command.exec())
}

#[cfg(test)]
pub mod tests {
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc::{Sender, channel};

    use super::*;

    /// What a server was given, and how its end is said.
    pub struct Given {
        door: UnixListener,
        way: UnixStream,
        says: Sender<Exit>,
    }

    #[derive(Clone, Default)]
    pub struct Fake(Arc<Mutex<BTreeMap<u64, Given>>>);

    impl Runs for Fake {
        fn start(&self, number: u64, door: OwnedFd, way: OwnedFd) -> io::Result<Receiver<Exit>> {
            let (says, exit) = channel();
            let given = Given {
                door: door.into(),
                way: way.into(),
                says,
            };
            self.0.lock().unwrap().insert(number, given);
            Ok(exit)
        }

        fn end(&self, number: u64) -> io::Result<()> {
            self.0.lock().unwrap().remove(&number);
            Ok(())
        }
    }

    impl Fake {
        pub fn running(&self) -> Vec<u64> {
            self.0.lock().unwrap().keys().copied().collect()
        }
    }

    struct Guest {
        folder: tempfile::TempDir,
        /// The compositor's, in the same place.
        wayland: UnixListener,
        servers: Arc<Servers>,
        fake: Fake,
    }

    const WORK: For = For::Containers;

    impl Guest {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let fake = Fake::default();
            let x11 = folder.path().join("x11");
            let servers = Arc::new(Servers::with(x11, Box::new(fake.clone())).unwrap());
            servers.prepare().unwrap();
            let path = folder.path().join("wayland");
            let wayland = UnixListener::bind(&path).unwrap();
            servers.open(&WORK, &path).unwrap();
            Self {
                folder,
                wayland,
                servers,
                fake,
            }
        }

        fn socket(&self) -> PathBuf {
            WORK.folder(&self.folder.path().join("x11"))
                .join(X11_SOCKET)
        }

        fn program(&self) -> UnixStream {
            UnixStream::connect(self.socket()).unwrap()
        }

        fn running(&self) -> Vec<u64> {
            self.fake.running()
        }

        fn until_running(&self, numbers: &[u64]) {
            let since = Instant::now();
            while self.running() != numbers {
                assert!(since.elapsed() < Duration::from_secs(10), "{numbers:?}");
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        fn wait(&self) {
            std::thread::sleep(Duration::from_millis(100));
        }

        /// A server takes who waits.
        fn takes(&self, number: u64) -> UnixStream {
            let given = self.fake.0.lock().unwrap();
            given[&number].door.accept().unwrap().0
        }

        /// It ends by itself, after it did its work or at once.
        fn ends(&self, number: u64, was_of_use: bool) {
            if was_of_use {
                let mut state = self.servers.state();
                let server = state.servers.get_mut(&number).unwrap();
                server.since = Instant::now().checked_sub(LEAST).unwrap();
            }
            let exit = Exit {
                code: Some(1),
                signal: None,
            };
            let says = self.fake.0.lock().unwrap()[&number].says.clone();
            says.send(exit).unwrap();
        }
    }

    fn is_turned_away(program: &mut UnixStream) -> bool {
        let limit = Some(Duration::from_secs(10));
        program.set_read_timeout(limit).unwrap();
        matches!(program.read(&mut [0]), Ok(0))
            || matches!(program.read(&mut [0]), Err(error) if error.kind() == io::ErrorKind::ConnectionReset)
    }

    #[test]
    fn a_server_runs_only_while_there_is_a_program() {
        let guest = Guest::new();
        guest.wait();
        assert_eq!(guest.running(), [0; 0]);
        let _first = guest.program();
        guest.until_running(&[1]);
        // To the compositor it is one more program of the same machine.
        let (mut compositor, _) = guest.wayland.accept().unwrap();
        let mut way = guest.fake.0.lock().unwrap()[&1].way.try_clone().unwrap();
        std::io::Write::write_all(&mut way, b"x").unwrap();
        compositor.read_exact(&mut [0]).unwrap();
        // Those who come later are the server's own.
        let _taken = guest.takes(1);
        let _second = guest.program();
        guest.wait();
        assert_eq!(guest.running(), [1]);
        let _taken = guest.takes(1);

        // One who comes while it ends has the next one.
        let _third = guest.program();
        guest.ends(1, true);
        guest.until_running(&[2]);
    }

    #[test]
    fn who_waits_for_a_server_that_does_not_come_hears_of_it() {
        let guest = Guest::new();
        let mut program = guest.program();
        guest.until_running(&[1]);
        guest.ends(1, false);
        assert!(is_turned_away(&mut program));
        guest.until_running(&[]);
        guest.wait();
        assert_eq!(guest.running(), [0; 0]);
        // The next one gets another try.
        let mut program = guest.program();
        guest.until_running(&[2]);
        guest.servers.turn_away();
        assert!(is_turned_away(&mut program));
        // Without a compositor's socket there is none.
        guest.ends(2, true);
        guest.until_running(&[]);
        fs::remove_file(guest.folder.path().join("wayland")).unwrap();
        assert!(is_turned_away(&mut guest.program()));
    }

    #[test]
    fn a_new_program_gets_its_own_once_the_screen_is_gone() {
        let guest = Guest::new();
        // Nothing to do without a server.
        guest.servers.renew();
        let _old = guest.program();
        guest.until_running(&[1]);
        let _taken = guest.takes(1);
        guest.servers.renew();
        guest.wait();
        assert_eq!(guest.running(), [1]);
        let _new = guest.program();
        guest.until_running(&[1, 2]);
        let _taken = guest.takes(2);
        // The end of the old one is nothing to the new one.
        guest.ends(1, false);
        guest.until_running(&[2]);
        let _more = guest.program();
        guest.wait();
        assert_eq!(guest.running(), [2]);
    }

    #[test]
    fn with_the_socket_all_its_servers_go() {
        let guest = Guest::new();
        let _old = guest.program();
        guest.until_running(&[1]);
        guest.servers.renew();
        let _new = guest.program();
        guest.until_running(&[1, 2]);
        guest.servers.close(&WORK);
        assert_eq!(guest.running(), [0; 0]);
        let path = guest.socket();
        assert!(!path.exists() && path.parent().unwrap().is_dir());
        // Again, as for a machine that was made anew.
        let wayland = guest.folder.path().join("wayland");
        guest.servers.open(&WORK, &wayland).unwrap();
        let mode = fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o666);
        let _program = guest.program();
        guest.until_running(&[3]);
    }

    #[test]
    fn it_is_where_x11_programs_look_unless_something_else_is() {
        let machine = tempfile::tempdir().unwrap();
        let at = |path: &str| machine.path().join(path);
        let owner = rustix::process::getuid().as_raw();
        let root = Root::at(machine.path()).unwrap();
        assert!(link(&root, owner).is_err());
        fs::create_dir(at("tmp")).unwrap();
        for _ in 0..2 {
            assert!(link(&root, owner).unwrap());
        }
        let leads = fs::read_link(at("tmp/.X11-unix/X0")).unwrap();
        assert_eq!(leads, Path::new("/run/hidecore/x11/X0"));
        let mode = |path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode(at("tmp/.X11-unix")), 0o1777);
        // A server of the machine's own.
        fs::remove_file(at("tmp/.X11-unix/X0")).unwrap();
        let _own = UnixListener::bind(at("tmp/.X11-unix/X0")).unwrap();
        assert!(!link(&root, owner).unwrap());
        // A user's link to a folder that is none of theirs.
        fs::remove_dir_all(at("tmp/.X11-unix")).unwrap();
        fs::create_dir(at("etc")).unwrap();
        let before = mode(at("etc"));
        std::os::unix::fs::symlink("../etc", at("tmp/.X11-unix")).unwrap();
        assert!(link(&root, owner).is_err());
        assert_eq!(mode(at("etc")), before);
        assert_eq!(fs::read_dir(at("etc")).unwrap().count(), 0);
    }
}
