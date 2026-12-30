//! The box: on Linux the user's own namespaces take the VM's place (ADR 0028).
//! The daemon runs this on the computer, without root, in three processes:
//!
//! - the **launcher** (`hidecore-guest box SPEC`) stays outside. It gives the
//!   box the user IDs it may use and its network, and waits for its end;
//! - the **way in** (`box-inside`) makes the namespaces, in the box's cgroup,
//!   and waits too: a PID namespace begins with a child;
//! - that child (`box-init`) puts together what the VM's kernel and
//!   [`crate::init`] make, moves in and becomes the agent, PID 1 there.

use hidecore_guest::remove::remove_all;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::thread::JoinHandle;

use hidecore_core::boxed::{DOOR, Spec};
use hidecore_core::guest::BootConfig;
use hidecore_core::subids::{self, Both, Given};
use rustix::fs::Mode;
use rustix::mount::{
    MountFlags, MountPropagationFlags, UnmountFlags, mount_bind, mount_bind_recursive,
    mount_change, unmount,
};
use rustix::process::{
    Pid, Signal, WaitOptions, chroot, getgid, getpid, getuid, kill_process, pivot_root,
    set_child_subreaper, waitpid,
};
use rustix::thread::UnshareFlags;

use crate::init::{self, AGENT, BASE, DATA, NETWORK, WINDOWS, mount_fs, shared};
use crate::{door, seal, sys};

/// Where the box asks for names: `pasta` passes what comes here on to the
/// computer's own server, also to one that listens only on its loopback.
const NAMES: &str = "169.254.1.53";

/// The devices the box has, of the computer's.
///
/// With `kvm` virtual machines are at full speed, and only a container that asks for it has
/// it. Whether that may open it the kernel says each time: who logs in is given it some time
/// after the engine started.
const DEVICES: [&str; 9] = [
    "null", "zero", "full", "random", "urandom", "tty", "fuse", "net/tun", "kvm",
];

/// Runs one of the three, and says what went wrong.
pub fn run(role: fn(&Spec) -> io::Result<ExitCode>, args: &[String]) -> ExitCode {
    let spec = args
        .first()
        .ok_or_else(|| io::Error::other("which one?"))
        .and_then(|spec| serde_json::from_str(spec).map_err(io::Error::other));
    match spec.and_then(|spec| role(&spec)) {
        Ok(code) => code,
        Err(error) => {
            log!("box: {error}");
            ExitCode::FAILURE
        }
    }
}

fn failed(what: &str, error: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{what}: {error}"))
}

/// The command that runs `role` for the same box.
fn this_program(role: &str, spec: &Spec) -> io::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        // It goes by its name, and may be the launcher of WSL's.
        .arg0(AGENT)
        .arg(role)
        .arg(serde_json::to_string(spec).map_err(io::Error::other)?);
    Ok(command)
}

/// The launcher.
pub fn launch(spec: &Spec) -> io::Result<ExitCode> {
    let folder = spec.data.parent().expect("in the data folder");
    let given = subids::keep(Path::new("/etc"), user(), folder)?;
    let ended = start(spec, given, None)?.wait()?;
    Ok(if ended.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Starts the box, and returns once it is whole but for what `box-init` does. Each side
/// tells the other with a byte that its part is done.
///
/// Root may start one for an ordinary user, `owner`, whose number is the group's, too:
/// then nothing in the box is root anywhere else, as if that user had started it. What it
/// has to say then comes through a pipe, and nothing that root has open is left to it.
pub fn start(spec: &Spec, given: Both, owner: Option<u32>) -> io::Result<Started> {
    let ids = Ids::of(given, owner);
    // `pasta` leaves the process that starts it, and is this one's from then on.
    set_child_subreaper(Some(getpid()))?;
    let mut command = this_program("box-inside", spec)?;
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    if let Some(owner) = owner {
        // Without root's groups, too.
        command.uid(owner).gid(owner).stderr(Stdio::piped());
        sys::leave_nothing_open()?;
    }
    sys::end_with_parent(&mut command);
    let mut inside = Started::new(command.spawn()?);
    let mut tell = inside.child.stdin.take().expect("piped");
    let mut told = inside.child.stdout.take().expect("piped");
    let pid = inside.child.id();
    let result = (|| {
        fs::write(spec.cgroup.join("cgroup.procs"), pid.to_string())
            .map_err(|error| failed("its cgroup", error))?;
        tell.write_all(b"c")?;
        told.read_exact(&mut [0])?;
        for ids in &ids {
            if owner.is_some() {
                ids.write(pid)?;
            } else {
                ids.give(pid)?;
            }
        }
        tell.write_all(b"i")?;
        told.read_exact(&mut [0])?;
        connect(spec, pid, owner)?;
        tell.write_all(b"n")
    })();
    if let Err(error) = result {
        // What it says itself is nearer to the cause.
        drop(tell);
        let ended = inside.wait()?;
        if error.kind() != io::ErrorKind::UnexpectedEof {
            return Err(error);
        }
        return Err(failed("the way in", ended));
    }
    Ok(inside)
}

/// A box that was started.
pub struct Started {
    pub child: Child,
    /// Passes on what it says, if that comes through a pipe.
    says: Option<JoinHandle<()>>,
}

impl Started {
    fn new(mut child: Child) -> Self {
        let says = child.stderr.take().map(|mut says| {
            std::thread::spawn(move || {
                let _ = io::copy(&mut says, &mut io::stderr());
            })
        });
        Self { child, says }
    }

    /// Waits for its end, and until all is passed on that it said. Its network ends with it.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        let ended = self.child.wait()?;
        if let Err(error) = disconnect() {
            // It sees by itself that nobody is there, within a second or so.
            log!("box: pasta: {error}");
        }
        if let Some(says) = self.says.take() {
            let _ = says.join();
        }
        Ok(ended)
    }
}

fn user() -> u32 {
    getuid().as_raw()
}

/// The IDs a box has: the user's own is root's, and the others are those the
/// computer set aside for the user.
struct Ids {
    program: &'static str,
    /// The file of a process that has them.
    file: &'static str,
    own: u32,
    given: Given,
}

impl Ids {
    fn of(both: Both, owner: Option<u32>) -> [Self; 2] {
        [
            Self {
                program: "newuidmap",
                file: "uid_map",
                own: owner.unwrap_or_else(user),
                given: both.users,
            },
            Self {
                program: "newgidmap",
                file: "gid_map",
                own: owner.unwrap_or_else(|| getgid().as_raw()),
                given: both.groups,
            },
        ]
    }

    /// Each line of the map: the first ID in the box, the first on the computer,
    /// and how many.
    fn map(&self) -> Vec<[u32; 3]> {
        let Given {
            containers,
            machines,
        } = self.given;
        let mut map = vec![[0, self.own, 1], [1, containers.first, containers.count]];
        map.extend(machines.map(|range| [subids::MACHINE, range.first, range.count]));
        map
    }

    /// Gives them as root, who needs nobody's leave.
    fn write(&self, pid: u32) -> io::Result<()> {
        let mut text = String::new();
        for [here, there, count] in self.map() {
            text += &format!("{here} {there} {count}\n");
        }
        // The kernel takes it in one piece, once.
        fs::write(format!("/proc/{pid}/{}", self.file), text)
            .map_err(|error| failed(self.file, error))
    }

    fn give(&self, pid: u32) -> io::Result<()> {
        let output = Command::new(self.program)
            .arg(pid.to_string())
            .args(self.map().as_flattened().iter().map(u32::to_string))
            .output()
            .map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => io::Error::other(format!(
                    "no {} on this computer: install the package uidmap \
                     (shadow-utils on Fedora)",
                    self.program
                )),
                _ => failed(self.program, error),
            })?;
        if output.status.success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&output.stderr);
        Err(failed(self.program, said.trim()))
    }
}

/// Has `pasta` carry the network of the process `pid`, until [`disconnect`].
fn connect(spec: &Spec, pid: u32, owner: Option<u32>) -> io::Result<()> {
    let mut pasta = Command::new(&spec.pasta);
    pasta.args(network(pid));
    if let Some(owner) = owner {
        pasta.uid(owner).gid(owner);
    }
    let output = pasta
        .output()
        .map_err(|error| failed(&spec.pasta.display().to_string(), error))?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    Err(failed("pasta", said.trim()))
}

/// Ends what [`connect`] started. Nobody uses it any more.
fn disconnect() -> io::Result<()> {
    for thread in fs::read_dir("/proc/self/task")? {
        // Threads and other children may end meanwhile.
        let Ok(children) = fs::read_to_string(thread?.path().join("children")) else {
            continue;
        };
        for child in children.split_whitespace() {
            let Ok(name) = fs::read_to_string(format!("/proc/{child}/comm")) else {
                continue;
            };
            // Its other name is that of the build for newer processors, `pasta.avx2`.
            if !name.starts_with("pasta") {
                continue;
            }
            // Nobody else gets the number of a child that was not waited for.
            let child = child.parse().ok().and_then(Pid::from_raw);
            let child = child.ok_or_else(|| io::Error::other("no number"))?;
            kill_process(child, Signal::KILL)?;
            waitpid(Some(child), WaitOptions::empty())?;
        }
    }
    Ok(())
}

/// What `pasta` is told.
fn network(pid: u32) -> Vec<String> {
    let mut args: Vec<String> = [
        "--quiet",
        "--config-net",
        // By itself it makes the gateway's address the computer's loopback, and
        // with it whatever listens only there every container's.
        "--map-host-loopback",
        "none",
        "--no-map-gw",
        // The daemon carries the ports.
        "--tcp-ports",
        "none",
        "--udp-ports",
        "none",
        "--tcp-ns",
        "none",
        "--udp-ns",
        "none",
        "--dns-forward",
        NAMES,
    ]
    .map(String::from)
    .into();
    args.extend(["--userns".into(), format!("/proc/{pid}/ns/user")]);
    args.extend(["--netns".into(), format!("/proc/{pid}/ns/net")]);
    args
}

/// What [`check`] ends with where AppArmor is in the way, which a profile
/// changes.
const NO_PROFILE: u8 = 3;

/// Whether this user can have a box, and why not (`box-check`).
pub fn check(_: &[String]) -> ExitCode {
    with_ids("box-checking", &[], None)
}

pub fn checking(_: &[String]) -> ExitCode {
    with_ids_inside(|| {
        // Without a profile a program gets a user namespace on Ubuntu, and can do
        // nothing in it.
        sys::unshare(UnshareFlags::NEWNS).map_err(refused)?;
        mount_change(
            "/",
            MountPropagationFlags::PRIVATE | MountPropagationFlags::REC,
        )
        .map_err(|error| refused(error.into()))
    })
}

/// Deletes the folder in `args` with all that containers left in it: their
/// users' files are only in reach with the box's IDs (`box-delete FOLDER`).
pub fn delete(args: &[String]) -> ExitCode {
    with_ids("box-deleting", args, args.first().map(Path::new))
}

pub fn deleting(args: &[String]) -> ExitCode {
    with_ids_inside(|| {
        let folder = args.first().ok_or_else(|| io::Error::other("which one?"))?;
        // Which IDs they are goes last, for a second try.
        let first = Path::new(folder).join("data");
        let first = if first.exists() {
            remove(&first)
        } else {
            Ok(())
        };
        first.and_then(|()| remove(Path::new(folder)))
    })
}

/// Removes the cgroup of a box that has ended, with those below it: a machine's own system
/// makes some that belong to its users, and their folders are only in reach with the box's
/// IDs (`box-clear FOLDER CGROUP`, the first for which IDs those are).
pub fn clear(args: &[String]) -> ExitCode {
    with_ids("box-clearing", args, args.first().map(Path::new))
}

pub fn clearing(args: &[String]) -> ExitCode {
    with_ids_inside(|| {
        let cgroup = args.get(1).ok_or_else(|| io::Error::other("which one?"))?;
        hidecore_core::boxed::remove_cgroups(Path::new(cgroup))
            .map_err(|error| failed(cgroup, error))
    })
}

fn remove(folder: &Path) -> io::Result<()> {
    remove_all(folder).map_err(|error| failed(&folder.display().to_string(), error))
}

/// Runs this program as `role`, as root of a user namespace with the IDs that a
/// box has, or the one whose data is in `folder`.
fn with_ids(role: &str, args: &[String], folder: Option<&Path>) -> ExitCode {
    let done = (|| {
        let ids = Ids::of(subids::of(Path::new("/etc"), user(), folder)?, None);
        let mut child = Command::new(std::env::current_exe()?)
            .arg(role)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let ready = child.stdout.take().expect("piped").read_exact(&mut [0]);
        // Closed without a word, it gives up.
        let mut tell = child.stdin.take().expect("piped");
        let given = match ready {
            Ok(()) => ids.iter().try_for_each(|ids| ids.give(child.id())),
            // It said why itself.
            Err(_) => Ok(()),
        };
        if given.is_ok() {
            let _ = tell.write_all(b"i");
        }
        drop(tell);
        let ended = child.wait()?;
        given?;
        let code = ended.code().and_then(|code| u8::try_from(code).ok());
        Ok(ExitCode::from(code.unwrap_or(1)))
    })();
    done.unwrap_or_else(|error: io::Error| {
        log!("box: {error}");
        ExitCode::FAILURE
    })
}

/// The other side: `work`, once it is root there.
fn with_ids_inside(work: impl FnOnce() -> io::Result<()>) -> ExitCode {
    let done = (|| {
        sys::unshare(UnshareFlags::NEWUSER).map_err(refused)?;
        io::stdout().write_all(b".")?;
        io::stdout().flush()?;
        if io::stdin().read_exact(&mut [0]).is_err() {
            // The launcher says why.
            return Ok(ExitCode::FAILURE);
        }
        work().map(|()| ExitCode::SUCCESS)
    })();
    done.unwrap_or_else(|error: io::Error| {
        log!("box: {error}");
        if apparmor_refuses() {
            ExitCode::from(NO_PROFILE)
        } else {
            ExitCode::FAILURE
        }
    })
}

/// Whether a kernel's setting has this value.
fn is_set(setting: &str, value: &str) -> bool {
    fs::read_to_string(Path::new("/proc/sys").join(setting)).is_ok_and(|now| now.trim() == value)
}

fn apparmor_refuses() -> bool {
    is_set("kernel/apparmor_restrict_unprivileged_userns", "1")
}

/// The way in.
pub fn inside(spec: &Spec) -> io::Result<ExitCode> {
    match enter(spec) {
        // The launcher gave up, and says why itself. The first complaint is the one that the
        // user reads.
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(ExitCode::FAILURE),
        ended => ended,
    }
}

fn enter(spec: &Spec) -> io::Result<ExitCode> {
    let (mut told, mut tell) = (io::stdin(), io::stdout());
    let mut wait = || told.read_exact(&mut [0]);
    let mut done = || tell.write_all(b".").and_then(|()| tell.flush());
    // In the cgroup, which becomes the root of the box's.
    wait()?;
    sys::unshare(UnshareFlags::NEWUSER).map_err(refused)?;
    done()?;
    wait()?;
    // Forgotten with the change of user.
    rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::KILL))?;
    sys::unshare(
        UnshareFlags::NEWNS
            | UnshareFlags::NEWPID
            | UnshareFlags::NEWNET
            | UnshareFlags::NEWUTS
            | UnshareFlags::NEWIPC
            | UnshareFlags::NEWCGROUP,
    )
    .map_err(refused)?;
    // A cgroup with processes in it hands no controllers down.
    let leaf = spec.cgroup.join("agent");
    fs::create_dir(&leaf)?;
    fs::write(leaf.join("cgroup.procs"), "0")?;
    done()?;
    wait()?;
    let mut command = this_program("box-init", spec)?;
    command.stdin(Stdio::null()).stdout(Stdio::null());
    sys::end_with_parent(&mut command);
    let ended = command.status()?;
    if ended.success() {
        return Ok(ExitCode::SUCCESS);
    }
    Err(io::Error::other(format!("it ended with {ended}")))
}

/// The kernel gives this user no namespaces: why, where that is known.
fn refused(error: io::Error) -> io::Error {
    let why = if apparmor_refuses() {
        "AppArmor lets only programs it knows make user namespaces, and has no profile for \
         hideCore's: see \
         https://hidecore.app/guide/troubleshooting.html#hidecore-does-not-start"
    } else if is_set("kernel/unprivileged_userns_clone", "0") {
        "the setting kernel.unprivileged_userns_clone keeps users from making namespaces"
    } else if is_set("user/max_user_namespaces", "0") {
        "the setting user.max_user_namespaces allows none"
    } else {
        return failed("making its namespaces", error);
    };
    failed(why, error)
}

/// PID 1 of the box, until it is the agent.
pub fn init(spec: &Spec) -> io::Result<ExitCode> {
    let boot = BootConfig::from_kernel_args(&spec.boot);
    mount_change(
        "/",
        MountPropagationFlags::PRIVATE | MountPropagationFlags::REC,
    )
    .map_err(|error| refused(error.into()))?;
    let room = spec.run.join("root");
    fs::create_dir_all(&room)?;
    let nosuid_nodev = MountFlags::NOSUID | MountFlags::NODEV;
    let still = nosuid_nodev | MountFlags::NOEXEC;
    let mount = |source: &str, target: &Path, fstype: &str, flags, data: &str| {
        fs::create_dir_all(target)?;
        mount_fs(source, &target.to_string_lossy(), fstype, flags, data)
    };
    mount("tmpfs", &room, "tmpfs", MountFlags::empty(), "mode=0755").map_err(refused)?;
    let (upper, work, root) = (room.join("upper"), room.join("work"), room.join("root"));
    for folder in [&upper, &work] {
        fs::create_dir(folder)?;
    }
    let layers = format!(
        "lowerdir={},upperdir={},workdir={}",
        escaped(&spec.base),
        escaped(&upper),
        escaped(&work)
    );
    mount("overlay", &root, "overlay", MountFlags::empty(), &layers)?;

    let at = |path: &str| root.join(path.trim_start_matches('/'));
    mount("proc", &at("/proc"), "proc", still, "")?;
    mount("sysfs", &at("/sys"), "sysfs", still, "")?;
    mount("cgroup2", &at("/sys/fs/cgroup"), "cgroup2", still, "")?;
    mount("tmpfs", &at("/run"), "tmpfs", nosuid_nodev, "mode=0755")?;
    mount("tmpfs", &at("/tmp"), "tmpfs", nosuid_nodev, "mode=1777")?;
    devices(&at("/dev"))?;

    let bind = |source: &Path, target: PathBuf| {
        fs::create_dir_all(&target)?;
        mount_bind_recursive(source, &target)
            .map_err(|error| failed(&source.display().to_string(), error))
    };
    bind(&spec.base, at(BASE))?;
    bind(&spec.data, at(DATA))?;
    bind(&spec.run.join(DOOR), at(door::DOOR))?;
    for share in &boot.shares {
        // With what is mounted in it.
        if let Err(error) = bind(
            Path::new(&share.path),
            at(&shared(&share.path).to_string_lossy()),
        ) {
            log!("share {error}");
        }
    }

    if let Some(windows) = &spec.windows
        && let Err(error) = bind(windows, at(WINDOWS))
    {
        log!("windows of Linux programs: {error}");
    }

    rustix::system::sethostname(b"hidecore")?;
    fs::write(at("/etc/hostname"), "hidecore\n")?;
    fs::write(
        at("/etc/hosts"),
        "127.0.0.1\tlocalhost hidecore\n::1\tlocalhost hidecore\n",
    )?;
    fs::create_dir_all(at(NETWORK))?;
    let here = fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
    fs::write(at(NETWORK).join("resolv.conf"), resolv_conf(&here))?;
    fs::write(at(init::BOXED), &spec.boot)?;
    if let Some((first, last)) = spec.ports {
        let range = at("/proc/sys/net/ipv4/ip_local_port_range");
        fs::write(range, format!("{first} {last}"))?;
    }

    let old = at("/run/oldroot");
    fs::create_dir(&old)?;
    std::env::set_current_dir(&root)?;
    pivot_root(".", "run/oldroot")?;
    chroot(".")?;
    std::env::set_current_dir("/")?;
    unmount("/run/oldroot", UnmountFlags::DETACH)?;
    fs::remove_dir("/run/oldroot")?;
    rustix::process::umask(Mode::from_raw_mode(0o022));
    if spec.sealed {
        // From here on, and for all that the agent starts.
        sys::filter_calls(&seal::against_vsock(), false)
            .map_err(|error| failed("its filter", error))?;
    }
    let error = Command::new(AGENT)
        .arg("agent")
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
        .exec();
    Err(failed(AGENT, error))
}

/// A path among an overlay's options.
fn escaped(path: &Path) -> String {
    let mut text = String::new();
    for letter in path.to_string_lossy().chars() {
        if matches!(letter, '\\' | ',' | ':') {
            text.push('\\');
        }
        text.push(letter);
    }
    text
}

/// The few devices, and terminals and shared memory of the box's own.
fn devices(dev: &Path) -> io::Result<()> {
    let on = |target: &str| dev.join(target).to_string_lossy().into_owned();
    fs::create_dir_all(dev)?;
    mount_fs(
        "tmpfs",
        &dev.to_string_lossy(),
        "tmpfs",
        MountFlags::NOSUID,
        "mode=0755",
    )?;
    for device in DEVICES {
        let (source, target) = (Path::new("/dev").join(device), dev.join(device));
        if !source.exists() {
            continue;
        }
        fs::create_dir_all(target.parent().expect("in /dev"))?;
        fs::write(&target, "")?;
        mount_bind(&source, &target)?;
    }
    for folder in ["pts", "shm", "mqueue"] {
        fs::create_dir(dev.join(folder))?;
    }
    let still = MountFlags::NOSUID | MountFlags::NOEXEC;
    mount_fs(
        "devpts",
        &on("pts"),
        "devpts",
        still,
        "newinstance,ptmxmode=0666,mode=0620,gid=5",
    )?;
    mount_fs(
        "shm",
        &on("shm"),
        "tmpfs",
        MountFlags::NOSUID | MountFlags::NODEV,
        "mode=1777",
    )?;
    mount_fs(
        "mqueue",
        &on("mqueue"),
        "mqueue",
        still | MountFlags::NODEV,
        "",
    )?;
    for (name, target) in [
        ("ptmx", "pts/ptmx"),
        ("fd", "/proc/self/fd"),
        ("stdin", "/proc/self/fd/0"),
        ("stdout", "/proc/self/fd/1"),
        ("stderr", "/proc/self/fd/2"),
    ] {
        std::os::unix::fs::symlink(target, dev.join(name))?;
    }
    Ok(())
}

/// The computer's `/etc/resolv.conf`, with [`NAMES`] for its servers.
fn resolv_conf(here: &str) -> String {
    let mut text = format!("nameserver {NAMES}\n");
    for line in here.lines().map(str::trim) {
        // `edns0` and `trust-ad` are between a program and its server.
        if line.starts_with("search ") || line.starts_with("domain ") {
            text.push_str(line);
            text.push('\n');
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_has_its_place_above_the_containers() {
        let range = |first, count| subids::Range { first, count };
        let ids = Ids {
            program: "newuidmap",
            file: "uid_map",
            own: 1000,
            given: Given {
                containers: range(100_000, subids::CONTAINERS),
                machines: Some(range(2_097_152, 4_194_304)),
            },
        };
        let machines = [65536, 2_097_152, 4_194_304];
        assert_eq!(ids.map(), [[0, 1000, 1], [1, 100_000, 65535], machines]);
    }

    #[test]
    fn the_computers_loopback_stays_its_own() {
        let args = network(7);
        let value = |name: &str| {
            let at = args.iter().position(|arg| arg == name);
            at.map(|at| args[at + 1].as_str())
        };
        assert_eq!(value("--map-host-loopback"), Some("none"));
        assert!(args.iter().any(|arg| arg == "--no-map-gw"));
        for ports in ["--tcp-ports", "--udp-ports", "--tcp-ns", "--udp-ns"] {
            assert_eq!(value(ports), Some("none"), "{ports}");
        }
    }

    #[test]
    fn names_are_asked_for_through_pasta() {
        let here =
            "# from systemd\nnameserver 127.0.0.53\noptions edns0 trust-ad\nsearch lan x.org\n";
        assert_eq!(
            resolv_conf(here),
            format!("nameserver {NAMES}\nsearch lan x.org\n")
        );
        assert_eq!(resolv_conf(""), format!("nameserver {NAMES}\n"));
    }

    #[test]
    fn paths_in_an_overlays_options() {
        assert_eq!(escaped(Path::new("/home/a:b,c\\d")), "/home/a\\:b\\,c\\\\d");
    }
}
