//! What the Mac has to know of the machines that run: the ports they listen on
//! (ADR 0023, 5) and which of the host's folders a program in one watches
//! (ADRs 0015 and 0023, 4).
//!
//! Nothing says when either changes, so the agent looks: once a second at most,
//! and only at a machine that has used the processor since. Without that nothing
//! in it can have begun to listen or to watch.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use hidecore_core::guest::Protocol;
use hidecore_core::machine::Port;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, StatxFlags, fstat, open, statx};
use rustix::thread::{LinkNameSpaceType, move_into_link_name_space};

use super::{CGROUPS, Kept, Machines};
use crate::init::{HOST, shared};

/// How often it looks.
const EVERY: Duration = Duration::from_secs(1);

/// Looking for watches takes the longer the more there are: at most one part in
/// this many of the time goes into it.
const SHARE_OF_TIME: u32 = 20;

/// The most folders and files that are followed on the Mac for one machine.
const MOST_WATCHED: usize = 20_000;

/// What a system opens by itself, not its user: names, addresses, time.
const OF_THE_SYSTEM: [u16; 9] = [53, 67, 68, 123, 323, 546, 547, 5353, 5355];

/// The most ports of one machine that the Mac listens on, the lowest ones: each takes
/// two of the files that the daemon may have open.
const MOST_PORTS: usize = 256;

/// UDP says of no port that it is listened on. From here on Linux takes the
/// ports of those that only ask.
const OF_CLIENTS: u16 = 32_768;

/// The host's folders and files that something in a machine watches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Watched {
    /// Each with what is in it, but not with what is below that.
    pub folders: BTreeSet<String>,
    /// Those that are watched by themselves.
    pub files: BTreeSet<String>,
}

/// What was there at the last look at a machine.
#[derive(Default)]
pub struct Seen {
    /// The processor time it had used.
    used: Option<u64>,
    pub ports: Vec<Port>,
    pub watched: Watched,
    /// The programs that shells left running.
    pub left: Vec<String>,
    /// When to look for watches again.
    next: Option<Instant>,
    /// Where what is watched was: the kernel may have forgotten since.
    places: BTreeMap<Watch, (String, bool)>,
    /// Whether that was put off.
    waiting: bool,
}

impl Seen {
    /// Looks the next time, also if the machine did nothing.
    pub fn look_again(&mut self) {
        self.used = None;
    }
}

/// A socket that waits for others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Listener {
    address: SocketAddr,
    protocol: Protocol,
}

impl Machines {
    /// Looks at the machines for as long as the agent runs.
    pub async fn look(self: Arc<Self>) {
        let shares = Arc::new(shares());
        let mut changed = self.changed.subscribe();
        loop {
            let any = |all: &super::All| all.machines.iter().any(|machine| machine.running);
            if !any(&changed.borrow_and_update()) {
                if changed.changed().await.is_err() {
                    return;
                }
                continue;
            }
            let (this, shares) = (self.clone(), shares.clone());
            let _ = tokio::task::spawn_blocking(move || this.look_at_all(&shares)).await;
            tokio::time::sleep(EVERY).await;
        }
    }

    fn look_at_all(&self, shares: &[Shared]) {
        let kept: Vec<_> = {
            let kept = self.kept.lock().expect("never poisoned");
            kept.values().cloned().collect()
        };
        let mut new = false;
        for one in kept {
            if !one.up.load(Ordering::SeqCst) {
                continue;
            }
            match look_at(&one, shares) {
                Ok(changed) => new |= changed,
                Err(error) => log!("machine {}: looking at it: {error}", one.settings.name),
            }
        }
        if new {
            self.tell();
        }
    }

    /// Connects to a TCP port a machine listens on.
    pub fn reach_tcp(&self, name: &str, port: u16) -> io::Result<TcpStream> {
        self.reach(name, port, Protocol::Tcp, |address| {
            TcpStream::connect_timeout(&address, Duration::from_secs(5))
        })
    }

    /// A socket that talks to a UDP port of a machine's.
    pub fn reach_udp(&self, name: &str, port: u16) -> io::Result<UdpSocket> {
        self.reach(name, port, Protocol::Udp, |address| {
            let any: IpAddr = match address {
                SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
                SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
            };
            let socket = UdpSocket::bind((any, 0))?;
            socket.connect(address)?;
            Ok(socket)
        })
    }

    /// Opens a socket inside the machine's network, so that what listens on its
    /// loopback only is reached, too.
    fn reach<T: Send>(
        &self,
        name: &str,
        port: u16,
        protocol: Protocol,
        connect: impl FnOnce(SocketAddr) -> io::Result<T> + Send,
    ) -> io::Result<T> {
        let (pid, _, _) = self.running(name)?;
        let network = fs::File::open(format!("/proc/{pid}/ns/net"))?;
        let listener = listeners(pid)?
            .into_iter()
            .find(|one| one.address.port() == port && one.protocol == protocol)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::ConnectionRefused,
                    format!("nothing in {name} listens on port {port}"),
                )
            })?;
        // On a thread of its own: it stays in that network until it ends.
        std::thread::scope(|scope| {
            let connecting = scope.spawn(|| {
                move_into_link_name_space(network.as_fd(), Some(LinkNameSpaceType::Network))?;
                connect(listener.address)
            });
            connecting
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("the connection broke")))
        })
    }
}

/// Looks at one machine. Returns whether anything is new.
fn look_at(kept: &Kept, shares: &[Shared]) -> io::Result<bool> {
    // While it starts or stops there is nothing to see yet or any more.
    let Ok(run) = kept.run.try_lock() else {
        return Ok(false);
    };
    let Some(running) = &*run else {
        return Ok(false);
    };
    let cgroup = Path::new(CGROUPS).join(&kept.settings.name);
    // Before anything else is read: what happens meanwhile is seen next time.
    let used = used(&fs::read_to_string(cgroup.join("cpu.stat"))?);
    let mut seen = kept.seen.lock().expect("never poisoned");
    let quiet = used.is_some() && seen.used == used;
    if quiet && !seen.waiting {
        return Ok(false);
    }
    seen.used = used;
    let mut new = false;
    let wanted = kept.later.lock().expect("never poisoned").choices.ports;
    let ports = if wanted {
        ports(&listeners(running.init)?)
    } else {
        Vec::new()
    };
    new |= seen.ports != ports;
    seen.ports = ports;
    // What runs from an open shell is that shell's.
    let left = if kept.sessions.load(Ordering::SeqCst) > 0 {
        Vec::new()
    } else {
        left(&cgroup)
    };
    new |= seen.left != left;
    seen.left = left;
    let begin = Instant::now();
    seen.waiting = seen.next.is_some_and(|next| begin < next);
    if !seen.waiting && !shares.is_empty() {
        let watched = watched(&cgroup, shares, &mut seen.places);
        seen.next = Some(begin + begin.elapsed() * SHARE_OF_TIME);
        new |= seen.watched != watched;
        seen.watched = watched;
    }
    Ok(new)
}

/// The processor time in a cgroup's `cpu.stat`, in microseconds.
fn used(stat: &str) -> Option<u64> {
    stat.lines()
        .find_map(|line| line.strip_prefix("usage_usec "))?
        .trim()
        .parse()
        .ok()
}

/// The ports for the Mac among what is listened on.
fn ports(listeners: &[Listener]) -> Vec<Port> {
    let mut ports: Vec<_> = listeners
        .iter()
        .map(|listener| Port {
            port: listener.address.port(),
            protocol: listener.protocol,
            taken: false,
        })
        .filter(|port| !OF_THE_SYSTEM.contains(&port.port))
        .filter(|port| port.protocol == Protocol::Tcp || port.port < OF_CLIENTS)
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports.truncate(MOST_PORTS);
    ports
}

/// The sockets in the network of the process `pid` that wait for others, with
/// the address each is reached at from inside.
fn listeners(pid: i32) -> io::Result<Vec<Listener>> {
    let mut all = Vec::new();
    for (table, protocol) in [
        ("tcp", Protocol::Tcp),
        ("tcp6", Protocol::Tcp),
        ("udp", Protocol::Udp),
        ("udp6", Protocol::Udp),
    ] {
        let text = fs::read_to_string(format!("/proc/{pid}/net/{table}"))?;
        all.extend(text.lines().skip(1).filter_map(|line| {
            Some(Listener {
                address: listening(line, protocol)?,
                protocol,
            })
        }));
    }
    Ok(all)
}

/// Reads a line of one of those tables, if its socket waits for others.
fn listening(line: &str, protocol: Protocol) -> Option<SocketAddr> {
    let mut fields = line.split_whitespace().skip(1);
    let (local, _remote, state) = (fields.next()?, fields.next()?, fields.next()?);
    let waits = match protocol {
        Protocol::Tcp => "0A",
        // Not connected to anyone.
        Protocol::Udp => "07",
    };
    if state != waits {
        return None;
    }
    let (address, port) = local.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    // The kernel's own numbers, as they are in memory.
    let mut bytes = Vec::new();
    for at in (0..address.len()).step_by(8) {
        let word = u32::from_str_radix(address.get(at..at + 8)?, 16).ok()?;
        bytes.extend(word.to_ne_bytes());
    }
    let address: IpAddr = match bytes.len() {
        4 => Ipv4Addr::from(<[u8; 4]>::try_from(bytes).ok()?).into(),
        16 => Ipv6Addr::from(<[u8; 16]>::try_from(bytes).ok()?).to_canonical(),
        _ => return None,
    };
    let address = match address {
        IpAddr::V4(address) if address.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
        IpAddr::V6(address) if address.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
        address => address,
    };
    (port != 0).then(|| SocketAddr::new(address, port))
}

/// One of the host's folders, as the guest system has it.
pub struct Shared {
    device: u64,
    folder: OwnedFd,
}

fn shares() -> Vec<Shared> {
    let config = fs::read_to_string("/proc/cmdline")
        .map(|line| hidecore_core::guest::BootConfig::from_kernel_args(&line))
        .unwrap_or_default();
    let open_one = |path: PathBuf| -> io::Result<Shared> {
        // Not `O_PATH`: with one of those the kernel opens nothing by handle.
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let folder = open(path, flags, Mode::empty())?;
        Ok(Shared {
            device: fstat(&folder)?.st_dev,
            folder,
        })
    };
    let mut all = Vec::new();
    for share in config.shares {
        match open_one(shared(&share.path)) {
            Ok(share) => all.push(share),
            Err(error) => log!("watches in {}: {error}", share.path),
        }
    }
    all
}

/// A watch, as `/proc` tells of it: which file system, and the kernel's handle
/// of the file there.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Watch {
    device: u64,
    kind: i32,
    handle: Vec<u8>,
}

impl Watch {
    /// Reads `inotify wd:1 ino:2 sdev:2b mask:fc6 ignored_mask:0
    /// fhandle-bytes:c fhandle-type:81 f_handle:0200…`, all in hexadecimal.
    fn read(line: &str) -> Option<Self> {
        let mut fields = BTreeMap::new();
        for field in line.strip_prefix("inotify ")?.split_whitespace() {
            let (name, value) = field.split_once(':')?;
            fields.insert(name, value);
        }
        // The kernel's own form: 12 bits, then 20.
        let device = u32::from_str_radix(fields.get("sdev")?, 16).ok()?;
        let handle = fields.get("f_handle")?;
        Some(Self {
            device: rustix::fs::makedev(device >> 20, device & 0xf_ffff),
            kind: i32::from_str_radix(fields.get("fhandle-type")?, 16).ok()?,
            handle: (0..handle.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(handle.get(at..at + 2)?, 16).ok())
                .collect::<Option<_>>()?,
        })
    }
}

/// What the processes in `cgroup` watch of the host's folders. `places` has
/// where that was before, and then where it is.
fn watched(
    cgroup: &Path,
    shares: &[Shared],
    places: &mut BTreeMap<Watch, (String, bool)>,
) -> Watched {
    let mut watches = BTreeSet::new();
    let mut read = HashSet::new();
    each_process(cgroup, &mut |pid| {
        // It may end at any moment.
        let Ok(files) = fs::read_dir(format!("/proc/{pid}/fd")) else {
            return;
        };
        for file in files.flatten() {
            let is_inotify = fs::read_link(file.path())
                .is_ok_and(|target| target.as_os_str() == "anon_inode:inotify");
            if !is_inotify {
                continue;
            }
            let number = file.file_name();
            let info = Path::new("/proc").join(pid).join("fdinfo").join(number);
            let text = fs::read_to_string(info).unwrap_or_default();
            // Forked processes have the same ones.
            if read.insert(text.clone()) {
                let ours = |watch: &Watch| shares.iter().any(|one| one.device == watch.device);
                watches.extend(text.lines().filter_map(Watch::read).filter(ours));
            }
        }
    });
    let mut watched = Watched::default();
    let mut before = std::mem::take(places);
    for watch in watches {
        let share = shares.iter().find(|share| share.device == watch.device);
        let now = share.and_then(|share| place(&watch, share).ok());
        let Some((path, is_folder)) = now.or_else(|| before.remove(&watch)) else {
            continue;
        };
        places.insert(watch, (path.clone(), is_folder));
        if is_folder {
            watched.folders.insert(path);
        } else {
            watched.files.insert(path);
        }
    }
    trim(watched)
}

/// Without what a watched folder says anyway, and not more than is sensible.
fn trim(watched: Watched) -> Watched {
    let Watched { folders, mut files } = watched;
    files.retain(|file| {
        let parent = file.rsplit_once('/').map_or("", |(parent, _)| parent);
        !folders.contains(parent)
    });
    let left = MOST_WATCHED.saturating_sub(folders.len());
    if left < files.len() || folders.len() > MOST_WATCHED {
        log!("a machine watches more than {MOST_WATCHED} folders: not all are followed");
    }
    Watched {
        files: files.into_iter().take(left).collect(),
        folders: folders.into_iter().take(MOST_WATCHED).collect(),
    }
}

/// The path a watched file has on the host, and whether it is a folder. Asks
/// nothing of the host: what the kernel knows has to do.
fn place(watch: &Watch, share: &Shared) -> io::Result<(String, bool)> {
    let file = crate::sys::open_handle(share.folder.as_fd(), watch.kind, &watch.handle)?;
    let known = statx(
        &file,
        "",
        AtFlags::EMPTY_PATH | AtFlags::STATX_DONT_SYNC,
        StatxFlags::TYPE,
    )?;
    let kind = FileType::from_raw_mode(known.stx_mode.into());
    let path = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
    let path = path.to_string_lossy();
    path.strip_prefix(HOST)
        .filter(|path| path.starts_with('/') && !path.ends_with(" (deleted)"))
        .map(|path| (path.to_owned(), kind == FileType::Directory))
        .ok_or_else(|| io::ErrorKind::NotFound.into())
}

/// The names of the programs that sessions left running: what is in one of
/// logind's, what the user's own systemd runs, and what is in the cgroup of one
/// of ours where there is no systemd.
fn left(cgroup: &Path) -> Vec<String> {
    let mut names = BTreeSet::new();
    let mut add = |pid: &str| {
        let name = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
        // Of systemd's login itself.
        if !name.is_empty() && name.trim() != "(sd-pam)" {
            names.insert(name.trim().to_owned());
        }
    };
    let helpers = fs::read_dir(cgroup.join(super::HELPERS));
    for session in helpers.into_iter().flatten().flatten() {
        // Goes away once it is empty, and not before.
        if rustix::fs::rmdir(session.path()).is_err() {
            each_process(&session.path(), &mut add);
        }
    }
    each_of_the_user(&cgroup.join("user.slice"), &mut add);
    names.into_iter().collect()
}

/// Every process of a user's, but for the user's systemd itself and the message
/// bus that comes with it.
fn each_of_the_user(cgroup: &Path, with: &mut dyn FnMut(&str)) {
    let processes = fs::read_to_string(cgroup.join("cgroup.procs")).unwrap_or_default();
    processes.lines().for_each(&mut *with);
    for entry in fs::read_dir(cgroup).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && name != "init.scope"
            && !name.starts_with("dbus")
        {
            each_of_the_user(&entry.path(), with);
        }
    }
}

/// Whether anything but its init runs in a machine.
pub fn has_programs(cgroup: &Path) -> bool {
    let mut any = false;
    each_process(cgroup, &mut |pid| {
        let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
        any |= is_program(&status);
    });
    any
}

/// By `NSpid`, the numbers a process has in the VM and in the machine. What
/// holds the machine from outside has only the first.
fn is_program(status: &str) -> bool {
    let numbers = status.lines().find_map(|line| line.strip_prefix("NSpid:"));
    let inside = numbers.and_then(|numbers| numbers.split_whitespace().nth(1));
    inside.is_some_and(|number| number != "1")
}

/// Calls `with` for every process in a cgroup and those below it.
pub fn each_process(cgroup: &Path, with: &mut dyn FnMut(&str)) {
    let processes = fs::read_to_string(cgroup.join("cgroup.procs")).unwrap_or_default();
    processes.lines().for_each(&mut *with);
    for entry in fs::read_dir(cgroup).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            each_process(&entry.path(), with);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listening_sockets() {
        let tcp = |line: &str| listening(line, Protocol::Tcp).map(|address| address.to_string());
        let rest = "00000000:00000000 00:00000000 00000000  1000 0 12345 1";
        assert_eq!(
            tcp(&format!("0: 0100007F:0BB8 00000000:0000 0A {rest}")).as_deref(),
            Some("127.0.0.1:3000")
        );
        assert_eq!(
            tcp(&format!("0: 00000000:1F90 00000000:0000 0A {rest}")).as_deref(),
            Some("127.0.0.1:8080")
        );
        // Connected, not waiting.
        assert_eq!(
            tcp(&format!("0: 0100007F:0BB8 0100007F:9C40 01 {rest}")),
            None
        );
        let any = "00000000000000000000000000000000";
        assert_eq!(
            tcp(&format!("0: {any}:0050 {any}:0000 0A {rest}")).as_deref(),
            Some("[::1]:80")
        );
        // IPv4 on a socket of IPv6's.
        let mapped = "0000000000000000FFFF00000100007F";
        assert_eq!(
            tcp(&format!("0: {mapped}:0050 {any}:0000 0A {rest}")).as_deref(),
            Some("127.0.0.1:80")
        );
        assert_eq!(tcp("nonsense"), None);
        assert_eq!(tcp("0: 01:0050 00:0000 0A"), None);
    }

    #[test]
    fn the_ports_for_the_mac() {
        let listener = |port, protocol| Listener {
            address: (Ipv4Addr::LOCALHOST, port).into(),
            protocol,
        };
        let all = [
            listener(8080, Protocol::Tcp),
            listener(8080, Protocol::Tcp),
            listener(53, Protocol::Udp),
            listener(53, Protocol::Tcp),
            listener(40_000, Protocol::Tcp),
            // Someone who asked for a name.
            listener(40_000, Protocol::Udp),
            listener(1194, Protocol::Udp),
        ];
        let found: Vec<_> = ports(&all)
            .into_iter()
            .map(|port| (port.port, port.protocol))
            .collect();
        assert_eq!(
            found,
            [
                (1194, Protocol::Udp),
                (8080, Protocol::Tcp),
                (40_000, Protocol::Tcp)
            ]
        );
    }

    #[test]
    fn no_machine_takes_all_the_files_of_the_daemon() {
        let listeners: Vec<_> = (1000..60_000)
            .map(|port| Listener {
                address: (Ipv4Addr::LOCALHOST, port).into(),
                protocol: Protocol::Tcp,
            })
            .collect();
        let ports = ports(&listeners);
        assert_eq!((ports.len(), ports[0].port), (MOST_PORTS, 1000));
    }

    #[test]
    fn watches_in_proc() {
        let line = "inotify wd:3 ino:9e7e sdev:800013 mask:800afce ignored_mask:0 \
                    fhandle-bytes:8 fhandle-type:1 f_handle:7e9e0000640d1b6c";
        let watch = Watch::read(line).unwrap();
        assert_eq!(watch.device, rustix::fs::makedev(8, 0x13));
        assert_eq!((watch.kind, watch.handle.len()), (1, 8));
        assert_eq!(watch.handle[..2], [0x7e, 0x9e]);
        assert_eq!(Watch::read("pos:\t0"), None);
        assert_eq!(Watch::read("inotify wd:3 sdev:2 f_handle:7"), None);
    }

    #[test]
    fn a_file_in_a_watched_folder_needs_no_watch() {
        let set = |paths: &[&str]| paths.iter().map(|&path| path.to_owned()).collect();
        let trimmed = trim(Watched {
            folders: set(&["/Users/ana/app"]),
            files: set(&["/Users/ana/app/a.js", "/Users/ana/app/src/b.js", "/top"]),
        });
        assert_eq!(trimmed.files, set(&["/Users/ana/app/src/b.js", "/top"]));
    }

    #[test]
    fn programs_and_what_holds_them() {
        assert!(is_program("Name:\tcrond\nNSpid:\t812\t40\n"));
        assert!(!is_program("Name:\tinit\nNSpid:\t790\t1\n"));
        assert!(!is_program("Name:\thidecore-guest\nNSpid:\t788\n"));
        assert!(!is_program(""));
    }

    #[test]
    fn processor_time() {
        assert_eq!(used("usage_usec 1234\nuser_usec 1000\n"), Some(1234));
        assert_eq!(used(""), None);
    }
}
