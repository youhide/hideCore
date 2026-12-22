//! The box: on Linux the user's own namespaces take the VM's place (ADR 0028).
//! The daemon runs this on the computer, without root, in three processes:
//!
//! - the **launcher** (`hidecore-guest box SPEC`) stays outside. It gives the
//!   box the user IDs it may use and its network, and waits for its end;
//! - the **way in** (`box-inside`) makes the namespaces, in the box's cgroup,
//!   and waits too: a PID namespace begins with a child;
//! - that child (`box-init`) puts together what the VM's kernel and
//!   [`crate::init`] make, moves in and becomes the agent, PID 1 there.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use hidecore_core::boxed::{DOOR, Spec};
use hidecore_core::guest::BootConfig;
use rustix::fs::Mode;
use rustix::mount::{
    MountFlags, MountPropagationFlags, UnmountFlags, mount_bind, mount_bind_recursive,
    mount_change, unmount,
};
use rustix::process::{chroot, getgid, getuid, pivot_root};
use rustix::thread::UnshareFlags;

use crate::init::{self, AGENT, BASE, DATA, NETWORK, mount_fs, shared};
use crate::{door, sys};

/// Where the box asks for names: `pasta` passes what comes here on to the
/// computer's own server, also to one that listens only on its loopback.
const NAMES: &str = "169.254.1.53";

/// The devices the box has, of the computer's.
const DEVICES: [&str; 8] = [
    "null", "zero", "full", "random", "urandom", "tty", "fuse", "net/tun",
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
        .arg(role)
        .arg(serde_json::to_string(spec).map_err(io::Error::other)?);
    Ok(command)
}

/// The launcher. Each side tells the other with a byte that its part is done.
pub fn launch(spec: &Spec) -> io::Result<ExitCode> {
    let ids = [Ids::of_users()?, Ids::of_groups()?];
    let mut command = this_program("box-inside", spec)?;
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    sys::end_with_parent(&mut command);
    let mut inside = command.spawn()?;
    let mut tell = inside.stdin.take().expect("piped");
    let mut told = inside.stdout.take().expect("piped");
    let pid = inside.id();
    let result = (|| {
        fs::write(spec.cgroup.join("cgroup.procs"), pid.to_string())
            .map_err(|error| failed("its cgroup", error))?;
        tell.write_all(b"c")?;
        told.read_exact(&mut [0])?;
        for ids in &ids {
            ids.give(pid)?;
        }
        tell.write_all(b"i")?;
        told.read_exact(&mut [0])?;
        connect(spec, pid)?;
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
    let ended = inside.wait()?;
    Ok(if ended.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// The IDs a box has: the user's own is root's, and the others are those the
/// computer set aside for the user.
struct Ids {
    program: &'static str,
    own: u32,
    first: u32,
    count: u32,
}

impl Ids {
    fn of_users() -> io::Result<Self> {
        Self::read("/etc/subuid", "newuidmap", getuid().as_raw())
    }

    fn of_groups() -> io::Result<Self> {
        Self::read("/etc/subgid", "newgidmap", getgid().as_raw())
    }

    fn read(file: &str, program: &'static str, own: u32) -> io::Result<Self> {
        let user = getuid().as_raw();
        let names = fs::read_to_string("/etc/passwd").unwrap_or_default();
        // Whom /etc/passwd does not have, such as a user of a company's
        // directory, the session names.
        let name = name_of(&names, user).or_else(|| std::env::var("USER").ok());
        let given = fs::read_to_string(file).unwrap_or_default();
        let (first, count) = range(&given, user, name.as_deref()).ok_or_else(|| {
            io::Error::other(format!(
                "{file} sets no IDs aside for you: \
                 sudo usermod --add-subuids 100000-165535 --add-subgids 100000-165535 {}",
                name.as_deref().unwrap_or("USER")
            ))
        })?;
        Ok(Self {
            program,
            own,
            first,
            count,
        })
    }

    fn give(&self, pid: u32) -> io::Result<()> {
        let numbers = [pid, 0, self.own, 1, 1, self.first, self.count];
        let output = Command::new(self.program)
            .args(numbers.map(|number| number.to_string()))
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

/// The name of the user `id` in the text of `/etc/passwd`.
fn name_of(passwd: &str, id: u32) -> Option<String> {
    passwd.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        (fields.nth(1)?.parse() == Ok(id)).then(|| name.to_owned())
    })
}

/// The largest range that the text of `/etc/subuid` gives the user: its first
/// ID and how many.
fn range(given: &str, user: u32, name: Option<&str>) -> Option<(u32, u32)> {
    let ranges = given.lines().filter_map(|line| {
        let mut fields = line.trim().split(':');
        let whose = fields.next()?;
        let mine = Some(whose) == name || whose.parse() == Ok(user);
        let (first, count) = (fields.next()?.parse().ok()?, fields.next()?.parse().ok()?);
        (mine && count > 0).then_some((first, count))
    });
    ranges.max_by_key(|(_, count): &(u32, u32)| *count)
}

/// Has `pasta` carry the network of the process `pid`. It leaves by itself with
/// that process.
fn connect(spec: &Spec, pid: u32) -> io::Result<()> {
    let output = Command::new(&spec.pasta)
        .args(network(pid))
        .output()
        .map_err(|error| failed(&spec.pasta.display().to_string(), error))?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    Err(failed("pasta", said.trim()))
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
    with_ids("box-checking", &[])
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
    with_ids("box-deleting", args)
}

pub fn deleting(args: &[String]) -> ExitCode {
    with_ids_inside(|| {
        let folder = args.first().ok_or_else(|| io::Error::other("which one?"))?;
        fs::remove_dir_all(folder).map_err(|error| failed(folder, error))
    })
}

/// Runs this program as `role`, as root of a user namespace with the IDs that a
/// box has.
fn with_ids(role: &str, args: &[String]) -> ExitCode {
    let done = (|| {
        let ids = [Ids::of_users()?, Ids::of_groups()?];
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
         https://youhide.github.io/hideCore/guide/troubleshooting.html#hidecore-does-not-start"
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
    fn the_ids_a_user_was_given() {
        let passwd = "root:x:0:0::/root:/bin/sh\nana:x:1000:1000:Ana:/home/ana:/bin/bash\n";
        assert_eq!(name_of(passwd, 1000).as_deref(), Some("ana"));
        assert_eq!(name_of(passwd, 1001), None);
        let given = "rui:100000:65536\nana:165536:10\n1000:300000:65536\nana:1:0\nana:x\n";
        assert_eq!(range(given, 1000, Some("ana")), Some((300_000, 65536)));
        assert_eq!(range(given, 7, Some("ana")), Some((165_536, 10)));
        assert_eq!(range(given, 7, None), None);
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
