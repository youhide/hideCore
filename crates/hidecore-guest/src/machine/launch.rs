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

use hidecore_core::machine::Share;
use hidecore_guest::root::Root;
use rustix::fs::{CWD, Mode, OFlags, StatVfsMountFlags, open, statvfs};
use rustix::mount::{
    MountFlags, MountPropagationFlags, MoveMountFlags, OpenTreeFlags, UnmountFlags,
    mount_bind_recursive, mount_change, mount_remount, move_mount, open_tree, unmount,
};
use rustix::process::{
    Pid, PidfdFlags, Signal, chroot, ioctl_tiocsctty, pidfd_open, pivot_root, setsid,
};
use rustix::thread::{ThreadNameSpaceType, UnshareFlags, move_into_thread_name_spaces};
use serde::{Deserialize, Serialize};

use super::net::{Address, interface};
use super::{CGROUPS, HELPERS, PATH, STATE, ssh};
use crate::init::{AGENT, NETWORK, mount_fs, shared};
use crate::sys;

/// How many user IDs a machine has. Its root is the first of them.
const IDS: u32 = 1 << 20;

/// What outside ends with when the machine asked to be started again.
pub const AGAIN: u8 = 64;

/// What the machine is run with. It stands in a file that all three read.
#[derive(Debug, Serialize, Deserialize)]
pub struct Launch {
    pub name: String,
    /// Which range of IDs it has.
    pub number: u32,
    pub root: PathBuf,
    pub shares: Vec<Share>,
    pub address: Address,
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

    fn cgroup(&self) -> PathBuf {
        Path::new(CGROUPS).join(&self.name)
    }
}

/// The VM's ID for one of a machine's.
pub fn id_outside(number: u32, id: u32) -> u32 {
    IDS * (number + 1) + id
}

/// Runs one of the three, and says why it could not.
pub fn run(what: fn(&[String]) -> io::Result<u8>, args: &[String]) -> ExitCode {
    match what(args) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            log!("machine: {error}");
            ExitCode::FAILURE
        }
    }
}

// Outside

/// Speaks with inside over its input and output, a line for each step. Its own
/// output has one line, `init PID`.
pub fn outside(args: &[String]) -> io::Result<u8> {
    let launch = Launch::read(args)?;
    let cgroup = launch.cgroup();
    fs::create_dir_all(cgroup.join(HELPERS))?;
    // What is mounted here goes with this process.
    sys::unshare(UnshareFlags::NEWNS)?;
    mount_change(
        "/",
        MountPropagationFlags::DOWNSTREAM | MountPropagationFlags::REC,
    )?;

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

    let owner = id_outside(launch.number, 0);
    let prepared = (|| {
        hear("users")?;
        let map = format!("0 {owner} {IDS}\n");
        fs::write(format!("/proc/{pid}/uid_map"), &map)?;
        fs::write(format!("/proc/{pid}/gid_map"), &map)?;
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
        interface(launch.number, pid)?;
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

/// Mounts the machine's files where inside finds them, each owned by the ID it
/// has on the disk, but in the machine's own range.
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
    sys::map_owners(tree.as_fd(), users.as_fd())?;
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
    sys::unshare(
        UnshareFlags::NEWNS
            | UnshareFlags::NEWUTS
            | UnshareFlags::NEWIPC
            | UnshareFlags::NEWNET
            | UnshareFlags::NEWCGROUP,
    )?;
    say("namespaces")?;
    wait_for("namespaces")?;
    launch.address.configure()?;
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
    for name in [
        "null", "zero", "full", "random", "urandom", "tty", "fuse", "net/tun",
    ] {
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
    // What the agent has for it, and the VM's DNS servers.
    let bound = |source: &Path, path: &str, only_read: bool| {
        bind(source, &at(&root.folder(path)?))?;
        // The folder under the new mount, not the one it covers.
        if only_read {
            read_only(&at(&root.folder(path)?))?;
        }
        io::Result::Ok(())
    };
    bound(&state.join("shared"), "/run/hidecore/agent", false)?;
    bound(Path::new(NETWORK), "/run/hidecore/network", true)?;
    let keys = state.join("ssh");
    if keys.is_dir() {
        bound(&keys, ssh::KEYS, true)?;
    }

    // The host's folders at the host's paths, outer ones first so that a
    // folder inside another stays visible.
    let mut shares: Vec<_> = launch.shares.iter().collect();
    shares.sort_by_key(|share| share.path.len());
    for share in shares {
        let source = shared(&share.path);
        if source.is_dir() {
            bound(&source, &share.path, share.read_only)?;
        } else {
            log!(
                "machine {}: {} is not shared with the VM",
                launch.name,
                share.path
            );
        }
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

/// Makes a bind mount read-only. Who has no rights in the VM must leave the
/// limits the mount came with.
fn read_only(target: &str) -> io::Result<()> {
    let has = statvfs(target)?.f_flag;
    let mut flags = MountFlags::BIND | MountFlags::RDONLY;
    for (limit, flag) in [
        (StatVfsMountFlags::NOSUID, MountFlags::NOSUID),
        (StatVfsMountFlags::NODEV, MountFlags::NODEV),
        (StatVfsMountFlags::NOEXEC, MountFlags::NOEXEC),
    ] {
        if has.contains(limit) {
            flags |= flag;
        }
    }
    mount_remount(target, flags, "")
        .map_err(|error| io::Error::other(format!("making a mount read-only: {error}")))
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
    rustix::system::sethostname(launch.name.as_bytes())?;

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
        let mut command = Command::new(AGENT);
        command
            .args(["machine-enter", &self.pid.to_string()])
            .arg(self.cgroup())
            .arg(if self.terminal { "terminal" } else { "streams" })
            .args(program);
        command
    }
}

/// `machine-enter PID CGROUP terminal|streams PROGRAM ARGS…`: see [`Beside`].
pub fn enter(args: &[String]) -> io::Result<u8> {
    let [pid, cgroup, input, program, args @ ..] = args else {
        return Err(io::Error::other("what, and where?"));
    };
    let pid = pid.parse().ok().and_then(Pid::from_raw);
    let pid = pid.ok_or_else(|| io::Error::other("no such process"))?;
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
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .env("PATH", PATH)
        .uid(0)
        .gid(0)
        .current_dir("/");
    let status = command.status()?;
    let code = status.code().or(status.signal().map(|signal| 128 + signal));
    Ok(code.and_then(|code| u8::try_from(code).ok()).unwrap_or(1))
}
