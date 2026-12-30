//! Runs a machine (ADR 0023, 1 and 3): a system of its own user namespace, in
//! three processes, each this binary.
//!
//! - **outside** (`machine-outside FILE`) keeps the VM's rights. It gives the
//!   machine its user IDs, its cgroup, its files with their owners mapped, and
//!   its network interface, one after the other as the next one asks.
//! - **inside** (`machine-inside FILE`) is root only in the machine's user
//!   namespace. It builds what the machine sees and starts its PID 1.
//! - **init** (`machine-init FILE`) is that PID 1: it moves into the new root
//!   and becomes the machine's own `/sbin/init`, or a script.
//!
//! [`enter`] is a fourth: a program in a machine that runs.

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use hidecore_core::desktop::{For, PLACE, X11_PLACE};
use hidecore_core::machine::Share;
use hidecore_core::usb::NAMES;
use hidecore_guest::root::Root;
use rustix::fs::{CWD, Mode, OFlags, open};
use rustix::mount::{
    MountFlags, MountPropagationFlags, MoveMountFlags, OpenTreeFlags, UnmountFlags,
    mount_bind_recursive, mount_change, mount_remount, move_mount, open_tree, unmount,
};
use rustix::process::{
    Gid, Pid, PidfdFlags, Signal, Uid, chroot, ioctl_tiocsctty, pidfd_open, pivot_root, setsid,
};
use rustix::thread::{
    ThreadNameSpaceType, UnshareFlags, move_into_thread_name_spaces, set_thread_groups,
    set_thread_res_gid, set_thread_res_uid,
};
use serde::{Deserialize, Serialize};

use super::gifts::{Gift, Table};
use super::net::{Way, allow_ping};
use super::{CGROUPS, HELPERS, PATH, STATE, asks, devices, ssh};
use crate::init::{AGENT, HOST, NETWORK, WINDOWS, X11, boxed, mount_fs};
use crate::{seal, sys};
use hidecore_guest::ids::{self, Ids};

/// What outside ends with when the machine asked to be started again.
pub const AGAIN: u8 = 64;

/// What the machine is run with. It stands in a file that all three read.
#[derive(Debug, Serialize, Deserialize)]
pub struct Launch {
    pub name: String,
    pub ids: Ids,
    pub root: PathBuf,
    pub shares: Vec<Share>,
    /// Folders of the host's that no machine sees, whatever it is given.
    #[serde(default)]
    pub hidden: Vec<String>,
    pub way: Way,
    /// Where its cgroup is.
    pub cgroup: PathBuf,
    /// For a builder (ADR 0045), which is no machine of the user's: the folders and files that it
    /// gets, read-only, each with its place in there, instead of all that a machine gets.
    #[serde(default)]
    pub only: Option<Vec<(PathBuf, String)>>,
    /// Whether it gets `/dev/kvm`.
    #[serde(default)]
    pub kvm: bool,
    /// The machine's ID, for its init. `None` runs `script` instead.
    pub system: Option<String>,
    /// What `/bin/sh` runs as PID 1 when there is no init yet.
    pub script: String,
}

impl Launch {
    fn read(args: &[String]) -> io::Result<Self> {
        let file = args
            .first()
            .ok_or_else(|| io::Error::other("which machine?"))?;
        serde_json::from_slice(&fs::read(file)?).map_err(io::Error::other)
    }

    /// The machine's folder on the VM's `/run`.
    fn state(&self) -> PathBuf {
        Path::new(STATE).join(&self.name)
    }

    /// What it gets of the VM's folders, as outside leaves it for inside.
    fn gifts(&self) -> PathBuf {
        self.state().join("gifts.json")
    }
}

/// Runs what the program was started for, and says why it could not.
pub fn run(name: &str, what: fn(&[String]) -> io::Result<u8>, args: &[String]) -> ExitCode {
    match what(args) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            log!("{name}: {error}");
            ExitCode::FAILURE
        }
    }
}

// Outside

/// Speaks with inside over its input and output, a line for each step. Its own
/// output has one line, `init PID`.
pub fn outside(args: &[String]) -> io::Result<u8> {
    let launch = Launch::read(args)?;
    let cgroup = launch.cgroup.clone();
    fs::create_dir_all(cgroup.join(HELPERS))?;
    // What is mounted here goes with this process.
    sys::unshare(UnshareFlags::NEWNS)?;
    mount_change(
        "/",
        MountPropagationFlags::DOWNSTREAM | MountPropagationFlags::REC,
    )?;

    give(&launch)?;

    let mut command = Command::new(AGENT);
    command
        .arg("machine-inside")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    sys::end_with_parent(&mut command);
    let mut inside = command.spawn()?;
    let pid = inside.id();
    let mut to = inside.stdin.take().expect("a pipe");
    let mut from = BufReader::new(inside.stdout.take().expect("a pipe")).lines();
    let mut hear = |what: &str| match from.next() {
        Some(Ok(line)) if line.starts_with(what) => Ok(line),
        Some(Ok(line)) => Err(io::Error::other(format!("{line} instead of {what}"))),
        Some(Err(error)) => Err(error),
        None => Err(io::Error::other(format!("it ended before {what}"))),
    };

    let owner = launch.ids.outside(0);
    let prepared = (|| {
        hear("users")?;
        launch.ids.give(pid)?;
        attach_root(&launch, pid)?;
        // Its root may arrange its own cgroup, and nothing above.
        fs::write(cgroup.join("cgroup.procs"), pid.to_string())?;
        for file in [
            "",
            "cgroup.procs",
            "cgroup.subtree_control",
            "cgroup.threads",
        ] {
            std::os::unix::fs::chown(cgroup.join(file), Some(owner), Some(owner))?;
        }
        writeln!(to, "users")?;

        hear("namespaces")?;
        // The machine's cgroup namespace begins at its cgroup. An init hands
        // controllers down only if no other process is left there.
        fs::write(cgroup.join(HELPERS).join("cgroup.procs"), pid.to_string())?;
        launch.way.connect(pid)?;
        // The rest works without.
        if let Err(error) = ids::last(boxed()).and_then(|last| allow_ping(pid, last)) {
            log!("machine {}: ping: {error}", launch.name);
        }
        writeln!(to, "namespaces")?;
        hear("init ")
    })();
    match prepared {
        Ok(line) => println!("{line}"),
        Err(error) => {
            let _ = inside.kill();
            let _ = inside.wait();
            return Err(error);
        }
    }
    let status = inside.wait()?;
    Ok(status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .unwrap_or(1))
}

/// Mounts what the machine gets of the VM's folders where inside finds it.
fn give(launch: &Launch) -> io::Result<()> {
    let state = launch.state();
    let mut table = Table::new(state.join("given"))?;
    table.add(&state.join("shared"), "/run/hidecore/agent", false)?;
    table.add(Path::new(NETWORK), "/run/hidecore/network", true)?;
    if let Some(only) = &launch.only {
        for (source, target) in only {
            table.add(source, target, true)?;
        }
        return keep(launch, &table);
    }
    let keys = state.join("ssh");
    if keys.is_dir() {
        table.add(&keys, ssh::KEYS, true)?;
    }
    for said in table.add_shares(Path::new(HOST), &launch.shares, &launch.hidden)? {
        log!("machine {}: {said}", launch.name);
    }
    let asks = state.join("asks");
    if asks.is_dir() {
        table.add(&asks, asks::FOLDER, true)?;
        table.add(Path::new(AGENT), asks::TOOL, true)?;
    }
    let devices = devices::folder(&launch.name);
    if devices.is_dir() {
        table.add_what_changes(&devices, NAMES)?;
    }
    for (sockets, place) in [(WINDOWS, PLACE), (X11, X11_PLACE)] {
        if !Path::new(sockets).is_dir() {
            continue;
        }
        // Whether the socket is in there is the user's choice, at any time.
        let folder = For::Machine(launch.name.clone()).folder(Path::new(sockets));
        if let Err(error) =
            fs::create_dir_all(&folder).and_then(|()| table.add(&folder, place, true))
        {
            log!("machine {}: windows of its programs: {error}", launch.name);
        }
    }
    keep(launch, &table)
}

fn keep(launch: &Launch, table: &Table) -> io::Result<()> {
    let gifts = serde_json::to_vec(&table.gifts).map_err(io::Error::other)?;
    fs::write(launch.gifts(), gifts)
}

/// Mounts the machine's files where inside finds them. In the VM each belongs
/// there to the ID it has on the disk, but in the machine's own range.
fn attach_root(launch: &Launch, pid: u32) -> io::Result<()> {
    let users = open(
        format!("/proc/{pid}/ns/user"),
        OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let tree = open_tree(
        CWD,
        &launch.root,
        OpenTreeFlags::OPEN_TREE_CLONE | OpenTreeFlags::OPEN_TREE_CLOEXEC,
    )?;
    if launch.ids.are_translated() {
        sys::map_owners(tree.as_fd(), users.as_fd())?;
    }
    let root = launch.state().join("root");
    fs::create_dir_all(&root)?;
    move_mount(
        &tree,
        "",
        CWD,
        &root,
        MoveMountFlags::MOVE_MOUNT_F_EMPTY_PATH,
    )?;
    Ok(())
}

// Inside

pub fn inside(args: &[String]) -> io::Result<u8> {
    // Twice this program: in the new namespace it is nobody until it has its
    // IDs, and it takes on the first of them as it starts again.
    if std::env::var_os("HIDECORE_ROOT").is_none() {
        sys::unshare(UnshareFlags::NEWUSER)?;
        say("users")?;
        wait_for("users")?;
        return Err(Command::new(AGENT)
            .arg("machine-inside")
            .args(args)
            .env("HIDECORE_ROOT", "1")
            .uid(0)
            .gid(0)
            .exec());
    }
    // The change of user took it away.
    rustix::process::set_parent_process_death_signal(Some(Signal::KILL))?;
    let launch = Launch::read(args)?;
    sys::unshare(ids::NAMESPACES)?;
    say("namespaces")?;
    wait_for("namespaces")?;
    launch.way.configure()?;
    build(&launch)?;

    // From here on this process can start one other, which is PID 1.
    sys::unshare(UnshareFlags::NEWPID)?;
    let mut command = Command::new(AGENT);
    command
        .arg("machine-init")
        .args(args)
        .env_remove("HIDECORE_ROOT")
        .stdin(Stdio::null());
    if launch.system.is_some() {
        let console = launch.state().join("shared/console");
        let console = fs::OpenOptions::new().append(true).open(console)?;
        command.stdout(console.try_clone()?).stderr(console);
    } else {
        // Its errors are ours, which the agent reads.
        command.stdout(std::io::stderr());
    }
    sys::end_with_parent(&mut command);
    let mut init = command.spawn()?;
    say(&format!("init {}", init.id()))?;
    let status = init.wait()?;
    // How the kernel ends a PID 1 that asked for `reboot` or `poweroff`.
    const REBOOT: i32 = Signal::HUP.as_raw();
    const POWER_OFF: i32 = Signal::INT.as_raw();
    Ok(match (status.code(), status.signal()) {
        (_, Some(REBOOT)) => AGAIN,
        (_, Some(POWER_OFF)) => 0,
        (Some(code), _) => u8::try_from(code).unwrap_or(1),
        _ => 1,
    })
}

fn say(line: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{line}")?;
    out.flush()
}

fn wait_for(expected: &str) -> io::Result<()> {
    let mut line = String::new();
    // Nothing is read ahead: what starts next reads the same input.
    let input = rustix::stdio::stdin();
    let mut byte = [0];
    while rustix::io::read(input, &mut byte)? == 1 && byte != *b"\n" {
        line.push(char::from(byte[0]));
    }
    if line == expected {
        Ok(())
    } else {
        Err(io::Error::other(format!("{line:?} instead of {expected}")))
    }
}

/// What the machine sees besides its own files.
fn build(launch: &Launch) -> io::Result<()> {
    let state = launch.state();
    let root = state.join("root");
    // Whatever is mounted on it moves along with it later.
    mount_bind_recursive(&root, &root)?;
    let root = Root::at(&root)?;
    let nosuid = MountFlags::NOSUID;
    let nosuid_nodev = nosuid | MountFlags::NODEV;

    let dev = root.folder("/dev")?;
    let dev = at(&dev);
    mount_fs("tmpfs", &dev, "tmpfs", nosuid, "mode=0755")?;
    // The folder under the new mount, not the one it covers.
    let dev = root.folder("/dev")?;
    let dev = at(&dev);
    for name in ["pts", "shm", "mqueue", "net"] {
        fs::create_dir(format!("{dev}/{name}"))?;
    }
    let devices = ["null", "zero", "full", "random", "urandom", "tty"];
    let machines = launch.only.is_none().then_some(["fuse", "net/tun"]);
    let machines = machines.into_iter().flatten();
    let machines = machines.chain(launch.kvm.then_some("kvm"));
    for name in devices.into_iter().chain(machines) {
        let device = Path::new("/dev").join(name);
        if device.exists() {
            fs::File::create(format!("{dev}/{name}"))?;
            bind(&device, &format!("{dev}/{name}"))?;
        }
    }
    mount_fs(
        "devpts",
        &format!("{dev}/pts"),
        "devpts",
        nosuid | MountFlags::NOEXEC,
        "newinstance,ptmxmode=0666,mode=0620,gid=5",
    )?;
    mount_fs(
        "tmpfs",
        &format!("{dev}/shm"),
        "tmpfs",
        nosuid_nodev,
        "mode=1777",
    )?;
    for (target, name) in [
        ("pts/ptmx", "ptmx"),
        ("/proc/self/fd", "fd"),
        ("/proc/self/fd/0", "stdin"),
        ("/proc/self/fd/1", "stdout"),
        ("/proc/self/fd/2", "stderr"),
    ] {
        std::os::unix::fs::symlink(target, format!("{dev}/{name}"))?;
    }
    if launch.system.is_some() {
        fs::File::create(format!("{dev}/console"))?;
        bind(&state.join("shared/console"), &format!("{dev}/console"))?;
    }

    mount_fs(
        "tmpfs",
        &at(&root.folder("/run")?),
        "tmpfs",
        nosuid_nodev,
        "mode=0755",
    )?;
    let gifts: Vec<Gift> =
        serde_json::from_slice(&fs::read(launch.gifts())?).map_err(io::Error::other)?;
    for gift in gifts {
        let target = if gift.place.is_dir() {
            root.folder(&gift.target)?
        } else {
            root.write(&gift.target, "", 0o755)?;
            root.open(&gift.target, OFlags::PATH, Mode::empty())?
        };
        bind(&gift.place, &at(&target))?;
    }
    // Mount points for PID 1, which can only mount what belongs to it.
    for folder in ["/proc", "/sys"] {
        root.folder(folder)?;
    }
    Ok(())
}

fn bind(source: &Path, target: &str) -> io::Result<()> {
    mount_bind_recursive(source, target)
        .map_err(|error| io::Error::other(format!("binding {}: {error}", source.display())))
}

/// A path to what is open, wherever it was found.
fn at(folder: &OwnedFd) -> String {
    format!("/proc/self/fd/{}", folder.as_raw_fd())
}

// PID 1

pub fn init(args: &[String]) -> io::Result<u8> {
    rustix::process::set_parent_process_death_signal(Some(Signal::KILL))?;
    let launch = Launch::read(args)?;
    let path = launch.state().join("root");
    let root = Root::at(&path)?;
    let flags = MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC;
    mount_fs("proc", &at(&root.folder("/proc")?), "proc", flags, "")?;
    mount_fs("sysfs", &at(&root.folder("/sys")?), "sysfs", flags, "")?;
    mount_fs(
        "cgroup2",
        &at(&root.folder("/sys/fs/cgroup")?),
        "cgroup2",
        flags,
        "",
    )?;
    // By which udev and what depends on it know that they are not wanted.
    mount_remount(
        at(&root.folder("/sys")?),
        MountFlags::BIND | MountFlags::RDONLY | flags,
        "",
    )?;
    mount_fs(
        "mqueue",
        &at(&root.folder("/dev/mqueue")?),
        "mqueue",
        flags,
        "",
    )?;
    let name = match launch.only {
        Some(_) => "builder",
        None => &launch.name,
    };
    rustix::system::sethostname(name.as_bytes())?;

    std::env::set_current_dir(&path)?;
    pivot_root(".", ".")?;
    unmount(".", UnmountFlags::DETACH)?;
    chroot(".")?;
    std::env::set_current_dir("/")?;
    // systemd wants the mounts it makes to be seen by its services.
    mount_change(
        "/",
        MountPropagationFlags::SHARED | MountPropagationFlags::REC,
    )?;
    // The machine's cgroup, whose root an init takes for its own.
    fs::write("/sys/fs/cgroup/cgroup.procs", "0")?;

    // From here on, and for all that it starts.
    sys::filter_calls(&seal::against_log(), false)?;
    let mut command = match &launch.system {
        Some(id) => {
            let mut command = Command::new("/sbin/init");
            command
                .env_clear()
                .env("container", "hidecore")
                .env("container_uuid", id)
                .env("NOTIFY_SOCKET", "/run/hidecore/agent/notify")
                .env("TERM", "dumb");
            command
        }
        None => {
            let mut command = Command::new("/bin/sh");
            command.env_clear().args(["-c", &launch.script]);
            command
        }
    };
    Err(command.env("PATH", PATH).exec())
}

// In a machine that runs

/// A program of ours in a machine that runs, beside what its init started.
#[derive(Clone, Debug)]
pub struct Beside {
    pub machine: String,
    /// The machine's PID 1.
    pub pid: i32,
    /// A cgroup of its own among the machine's helpers.
    pub group: String,
    /// Whether its input is a terminal that it is to be at.
    pub terminal: bool,
}

impl Beside {
    pub fn cgroup(&self) -> PathBuf {
        let helpers = Path::new(CGROUPS).join(&self.machine).join(HELPERS);
        helpers.join(&self.group)
    }

    /// Runs a program as the machine's root, and ends with its exit code.
    pub fn command(&self, program: &[impl AsRef<std::ffi::OsStr>]) -> Command {
        self.command_as(&[0, 0], program)
    }

    /// The same as another one: `who` is the number of a user, and those of its groups, first
    /// the one that its files get.
    pub fn command_as(&self, who: &[u32], program: &[impl AsRef<std::ffi::OsStr>]) -> Command {
        let who: Vec<_> = who.iter().map(u32::to_string).collect();
        let mut command = Command::new(AGENT);
        command
            .args(["machine-enter", &self.pid.to_string()])
            .arg(self.cgroup())
            .arg(if self.terminal { "terminal" } else { "streams" })
            .arg(who.join(","))
            .args(program);
        command
    }
}

/// Becomes a user of the machine that this process has entered: for good, unless it is root.
fn become_one(who: &[u32]) -> io::Result<()> {
    let [user, group, others @ ..] = who else {
        return Err(io::Error::other("as whom?"));
    };
    // Its root first: the kernel takes all rights from who was root and is not any more.
    let root = (Uid::ROOT, Gid::ROOT);
    set_thread_res_gid(root.1, root.1, root.1)?;
    set_thread_res_uid(root.0, root.0, root.0)?;
    let others: Vec<_> = others.iter().copied().map(Gid::from_raw).collect();
    set_thread_groups(&others)?;
    let (user, group) = (Uid::from_raw(*user), Gid::from_raw(*group));
    set_thread_res_gid(group, group, group)?;
    set_thread_res_uid(user, user, user)?;
    Ok(())
}

/// `machine-enter PID CGROUP terminal|streams USER,GROUP,… PROGRAM ARGS…`: see [`Beside`].
pub fn enter(args: &[String]) -> io::Result<u8> {
    let [pid, cgroup, input, who, program, args @ ..] = args else {
        return Err(io::Error::other("what, and where?"));
    };
    let pid = pid.parse().ok().and_then(Pid::from_raw);
    let pid = pid.ok_or_else(|| io::Error::other("no such process"))?;
    let who: Result<Vec<u32>, _> = who.split(',').map(str::parse).collect();
    let who = who.map_err(io::Error::other)?;
    let init = pidfd_open(pid, PidfdFlags::empty())?;
    // Counted as the machine's, and gone with it.
    fs::create_dir_all(cgroup)?;
    fs::write(Path::new(cgroup).join("cgroup.procs"), "0")?;
    // By it what a client leaves behind is told from what was to stay.
    setsid()?;
    if input == "terminal" {
        // Ctrl-C reaches what is at it, and closing it ends that.
        ioctl_tiocsctty(rustix::stdio::stdin())?;
    }
    move_into_thread_name_spaces(
        init.as_fd(),
        ThreadNameSpaceType::USER
            | ThreadNameSpaceType::MOUNT
            | ThreadNameSpaceType::PROCESS_ID
            | ThreadNameSpaceType::HOST_NAME_AND_NIS_DOMAIN_NAME
            | ThreadNameSpaceType::INTER_PROCESS_COMMUNICATION
            | ThreadNameSpaceType::NETWORK
            | ThreadNameSpaceType::CONTROL_GROUP,
    )?;
    sys::filter_calls(&seal::against_log(), false)?;
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .env("PATH", PATH)
        .current_dir("/");
    become_one(&who)?;
    let status = command.status()?;
    let code = status.code().or(status.signal().map(|signal| 128 + signal));
    Ok(code.and_then(|code| u8::try_from(code).ok()).unwrap_or(1))
}
