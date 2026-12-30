//! Environments: system containers that share the VM's kernel, network and
//! data disk (ADRs 0005 and 0011). The docker environment is the first.
//!
//! An environment runs in two processes, both this binary:
//!
//! - the **launcher** (`hidecore-guest environment NAME`), a service of the
//!   agent: it enters the environment's cgroup, makes new mount, PID, UTS,
//!   IPC and cgroup namespaces, builds the root (an overlay on the base
//!   image, Docker's state bound from the data disk, the shares at their
//!   paths), moves into it and starts the init, then forwards a stop to it;
//! - the **init** (`hidecore-guest environment-init NAME`), PID 1 inside: it
//!   mounts `/proc`, `/sys` and the cgroups, and keeps the environment's
//!   program running until it is told to stop.

use hidecore_guest::remove::remove_all;
use std::fs;
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

use hidecore_core::desktop::{For, PLACE, X11_PLACE};
use hidecore_guest::places::Engine;
use hidecore_guest::volumes;
use rustix::fs::{Mode, OFlags, open, openat};
use rustix::mount::{
    MountFlags, MountPropagationFlags, UnmountFlags, mount_bind, mount_bind_recursive,
    mount_change, unmount,
};
use rustix::process::{chroot, getpid, pivot_root};
use rustix::thread::UnshareFlags;

use crate::init::{
    self, AGENT, BASE, DATA, HOLD, NETWORK, TRUST, WINDOWS, X11, delegate_controllers, mount_fs,
    shared,
};
use crate::reaper::{reaper, supervise};
use crate::trust;

/// The environments' state on the VM's `/run`.
const STATE: &str = "/run/environments";

/// Where the environments' cgroups live.
pub const CGROUPS: &str = "/sys/fs/cgroup/environments";

/// What an environment runs and keeps.
struct Spec {
    /// The program the init keeps running.
    program: &'static [&'static str],
    /// Directories kept on the data disk, by where they appear inside.
    kept: &'static [&'static str],
}

const DOCKER: Spec = Spec {
    program: &[
        "/usr/local/bin/dockerd",
        "--host=unix:///run/docker.sock",
        // Only root reaches the socket, through the agent: no docker group.
        "--group=root",
        "--log-level=warn",
        // runc, with the hybrid folders added (ADR 0017).
        "--add-runtime=hidecore=/usr/local/bin/hidecore-runtime",
        "--default-runtime=hidecore",
        // What a container prints is kept, by default without end: one that prints a large file
        // would fill the disk with a second one. A container with options of its own keeps them.
        "--log-opt=max-size=100m",
        "--log-opt=max-file=3",
    ],
    kept: &[
        "/var/lib/docker",
        "/var/lib/containerd",
        "/var/lib/hidecore",
    ],
};

fn spec(name: &str) -> io::Result<&'static Spec> {
    match name {
        "docker" => Ok(&DOCKER),
        _ => Err(io::Error::other(format!("no environment named {name}"))),
    }
}

/// The docker environment's API socket, as the VM sees it.
pub fn docker_socket() -> PathBuf {
    Path::new(STATE).join("docker/run/docker.sock")
}

/// The root of a running environment, with its mounts: its launcher's root.
pub fn root(name: &str) -> io::Result<rustix::fd::OwnedFd> {
    let procs = fs::read_to_string(
        Path::new(CGROUPS)
            .join(name)
            .join("supervisor/cgroup.procs"),
    )?;
    let pid = procs
        .split_whitespace()
        .next()
        .ok_or_else(|| io::Error::other(format!("the {name} environment is not running")))?;
    Ok(open(
        format!("/proc/{pid}/root"),
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?)
}

/// The process that is the first in a running environment, by its number here.
pub fn init_of(name: &str) -> io::Result<i32> {
    let procs = Path::new(CGROUPS).join(name).join("init/cgroup.procs");
    let procs = fs::read_to_string(procs)?;
    let is_first = |pid: &&str| {
        let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
        let numbers = status.lines().find_map(|line| line.strip_prefix("NSpid:"));
        // Its number here and its number inside.
        numbers.is_some_and(|numbers| {
            let numbers: Vec<_> = numbers.split_whitespace().collect();
            numbers.len() == 2 && numbers[1] == "1"
        })
    };
    let first = procs.split_whitespace().find(is_first);
    first
        .and_then(|pid| pid.parse().ok())
        .ok_or_else(|| io::Error::other(format!("the {name} environment is not running")))
}

/// The docker environment's engine, for reading its volumes and images.
pub fn engine() -> io::Result<Engine> {
    let name = "docker";
    let run = Path::new(STATE).join(name).join("run");
    Ok(Engine {
        docker: docker_socket(),
        // dockerd starts its own, below its `/run`.
        containerd: run.join("docker/containerd/containerd.sock"),
        root: root(name)?,
        here: kept_here,
        system: BASE.into(),
        filling: filling(),
        snapshots: volume_snapshots(),
    })
}

/// Where volumes are filled: on the disk that Docker's are on.
fn filling() -> PathBuf {
    kept_at("docker", "/var/lib/hidecore").join("volumes")
}

/// Where the snapshots of volumes are, on that disk too.
pub fn volume_snapshots() -> PathBuf {
    kept_at("docker", "/var/lib/hidecore").join("volume-snapshots")
}

/// Sees to the volumes that were being made or went back when the VM went, before Docker looks at them.
pub fn recover_volumes() {
    let volumes = kept_at("docker", "/var/lib/docker").join("volumes");
    match volumes::recover(&filling(), &volumes) {
        Ok(done) => done.iter().for_each(|done| log!("{done}")),
        Err(error) => log!("volumes that were being made: {error}"),
    }
    match volumes::kept::recover(&volume_snapshots()) {
        // There may be much to delete.
        Ok(left) => drop(std::thread::spawn(move || {
            for folder in left {
                if let Err(error) = remove_all(&folder) {
                    log!("{}: {error}", folder.display());
                }
            }
        })),
        Err(error) => log!("snapshots of volumes: {error}"),
    }
}

/// Where a path the docker environment keeps is on the data disk.
pub fn kept_here(path: &Path) -> PathBuf {
    DOCKER
        .kept
        .iter()
        .find_map(|kept| Some(kept_at("docker", kept).join(path.strip_prefix(kept).ok()?)))
        .unwrap_or_else(|| path.to_path_buf())
}

/// Where the folder `kept` of an environment is on the data disk.
fn kept_at(name: &str, kept: &str) -> PathBuf {
    Path::new(DATA)
        .join("environments")
        .join(name)
        .join(kept.trim_start_matches('/').replace('/', "-"))
}

/// Prepares the VM for environments: their cgroup, with every controller.
pub fn prepare() -> io::Result<()> {
    fs::create_dir_all(TRUST)?;
    fs::create_dir_all(HOLD)?;
    fs::create_dir_all(CGROUPS)?;
    delegate_controllers(Path::new(CGROUPS))
}

/// The launcher's entry point.
pub fn launch(args: &[String]) -> ExitCode {
    let Some(name) = args.first() else {
        log!("environment: which one?");
        return ExitCode::FAILURE;
    };
    match launch_inner(name) {
        Ok(code) => code,
        Err(error) => {
            log!("environment {name}: {error}");
            ExitCode::FAILURE
        }
    }
}

fn launch_inner(name: &str) -> io::Result<ExitCode> {
    let spec = spec(name)?;
    let config = init::boot_config()?;
    // Its own cgroup, which becomes the root of its cgroup namespace. The
    // launcher then steps into a leaf of it, so the init can hand every
    // controller down: a cgroup with processes in it cannot. Whatever a
    // previous run left there is killed first, and only then its state
    // removed: an overlay still in use must never lose its upper layer.
    let cgroup = Path::new(CGROUPS).join(name);
    kill_cgroup(&cgroup)?;
    remove_cgroup(&cgroup)?;
    fs::create_dir_all(cgroup.join("supervisor"))?;
    let state = Path::new(STATE).join(name);
    let _ = remove_all(&state);
    let (upper, work, root, run) = (
        state.join("upper"),
        state.join("work"),
        state.join("root"),
        state.join("run"),
    );
    for dir in [&upper, &work, &root, &run] {
        fs::create_dir_all(dir)?;
    }

    let cgroup_dir = open(
        &cgroup,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    fs::write(
        cgroup.join("cgroup.procs"),
        getpid().as_raw_nonzero().to_string(),
    )?;

    // Built before the unshare: a runtime on the current thread starts none.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    crate::sys::unshare(
        UnshareFlags::NEWNS
            | UnshareFlags::NEWPID
            | UnshareFlags::NEWUTS
            | UnshareFlags::NEWIPC
            | UnshareFlags::NEWCGROUP,
    )?;
    mount_change(
        "/",
        MountPropagationFlags::PRIVATE | MountPropagationFlags::REC,
    )?;

    let root_str = root.to_string_lossy();
    mount_fs(
        "overlay",
        &root_str,
        "overlay",
        MountFlags::empty(),
        &format!(
            "lowerdir={BASE},upperdir={},workdir={}",
            upper.display(),
            work.display()
        ),
    )?;
    let inside = |path: &str| root.join(path.trim_start_matches('/'));
    if init::boxed() {
        fs::copy(init::BOXED, inside(init::BOXED))?;
        // In a user's namespace the kernel mounts these only where one is in sight.
        for (kept, from) in IN_SIGHT {
            fs::create_dir_all(inside(kept))?;
            mount_bind(from, inside(kept))?;
        }
    }
    mount_bind_recursive("/dev", inside("/dev"))?;
    fs::create_dir_all(inside("/run"))?;
    mount_bind(&run, inside("/run"))?;
    for kept in spec.kept {
        let on_disk = kept_at(name, kept);
        fs::create_dir_all(&on_disk)?;
        fs::create_dir_all(inside(kept))?;
        mount_bind(&on_disk, inside(kept))?;
    }
    // The host's folders at the host's paths, outer ones first so that a
    // folder inside another stays visible.
    let mut shares: Vec<&str> = config
        .shares
        .iter()
        .map(|share| share.path.as_str())
        .collect();
    shares.sort_by_key(|path| path.len());
    for path in shares {
        let source = shared(path);
        if source.is_dir() {
            fs::create_dir_all(inside(path))?;
            mount_bind_recursive(&source, inside(path))?;
        }
    }
    // The VM's DNS servers, which `/etc/resolv.conf` points to, the certificates, which
    // may not have come yet, and who holds folders.
    for folder in [NETWORK, TRUST, HOLD] {
        fs::create_dir_all(inside(folder))?;
        mount_bind(folder, inside(folder))?;
        mount_remount_readonly(&inside(folder))?;
    }
    for (sockets, place) in [(WINDOWS, PLACE), (X11, X11_PLACE)] {
        if Path::new(sockets).is_dir()
            && let Err(error) = give_windows(sockets, &inside(place))
        {
            log!("environment {name}: windows of Linux programs: {error}");
        }
    }
    fs::write(inside("/etc/hostname"), format!("{name}\n"))?;
    fs::write(
        inside("/etc/hosts"),
        format!("127.0.0.1\tlocalhost {name}\n::1\tlocalhost {name}\n"),
    )?;

    // Move in.
    fs::create_dir_all(inside("/.oldroot"))?;
    std::env::set_current_dir(&root)?;
    pivot_root(".", ".oldroot")?;
    chroot(".")?;
    std::env::set_current_dir("/")?;
    unmount("/.oldroot", UnmountFlags::DETACH)?;
    fs::remove_dir("/.oldroot")?;

    let mut procs = fs::File::from(openat(
        &cgroup_dir,
        "supervisor/cgroup.procs",
        OFlags::WRONLY | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    procs.write_all(getpid().as_raw_nonzero().to_string().as_bytes())?;

    // The init is PID 1 of the new PID namespace, and dies with the
    // launcher. Since the unshare, the launcher cannot start threads (the
    // kernel refuses them a PID namespace other than their process's), so it
    // waits on one thread: for the init, and for a stop to pass on.
    runtime.block_on(async {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        let mut command = tokio::process::Command::new(AGENT);
        command
            .args(["environment-init", name])
            .env_clear()
            .env("PATH", PATH);
        crate::sys::die_with_parent(&mut command);
        let mut init = command.spawn()?;
        log!("environment {name}: started");
        loop {
            tokio::select! {
                status = init.wait() => {
                    return Ok(if status?.success() {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    });
                }
                _ = term.recv() => {
                    if let Some(pid) = init.id().and_then(|pid| i32::try_from(pid).ok()) {
                        crate::reaper::signal(pid, rustix::process::Signal::TERM);
                    }
                }
            }
        }
    })
}

/// Kills every process in the cgroup at `dir` and below, and waits until
/// they are gone.
pub fn kill_cgroup(dir: &Path) -> io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    fs::write(dir.join("cgroup.kill"), "1")?;
    for _ in 0..500 {
        let events = fs::read_to_string(dir.join("cgroup.events"))?;
        if events.lines().any(|line| line == "populated 0") {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err(io::Error::other(format!(
        "the processes in {} do not end",
        dir.display()
    )))
}

/// Removes the cgroup at `dir` and those below it, deepest first. Fails if a
/// process is still in one.
pub fn remove_cgroup(dir: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            remove_cgroup(&entry.path())?;
        }
    }
    fs::remove_dir(dir)
        .map_err(|error| io::Error::other(format!("removing {}: {error}", dir.display())))
}

/// Has the containers' folder of those with the desktop's `sockets` at `target`. A container is
/// given it only when the user says so.
fn give_windows(sockets: &str, target: &Path) -> io::Result<()> {
    let folder = For::Containers.folder(Path::new(sockets));
    fs::create_dir_all(&folder)?;
    fs::create_dir_all(target)?;
    mount_bind(&folder, target)?;
    mount_remount_readonly(target)
}

/// Makes a bind mount read-only: it takes a second call, after the bind. The limits it has
/// stay, which in a box nobody may take from a folder of the computer's.
fn mount_remount_readonly(target: &Path) -> io::Result<()> {
    let mount = open(target, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())?;
    crate::sys::limit_mount(mount.as_fd(), libc::MOUNT_ATTR_RDONLY, 0)
}

/// The box's own, until the init has mounted those of the environment.
const IN_SIGHT: [(&str, &str); 2] = [("/.proc", "/proc"), ("/.sys", "/sys")];

const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// The init's entry point, PID 1 inside the environment.
pub fn init(args: &[String]) -> ExitCode {
    let Some(name) = args.first() else {
        return ExitCode::FAILURE;
    };
    match init_inner(name) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            log!("environment {name}: {error}");
            ExitCode::FAILURE
        }
    }
}

fn init_inner(name: &str) -> io::Result<()> {
    let spec = spec(name)?;
    let nosuid_nodev = MountFlags::NOSUID | MountFlags::NODEV;
    for (source, target, fstype, flags, data) in [
        (
            "proc",
            "/proc",
            "proc",
            nosuid_nodev | MountFlags::NOEXEC,
            "",
        ),
        (
            "sysfs",
            "/sys",
            "sysfs",
            nosuid_nodev | MountFlags::NOEXEC,
            "",
        ),
        (
            "cgroup2",
            "/sys/fs/cgroup",
            "cgroup2",
            nosuid_nodev | MountFlags::NOEXEC,
            "",
        ),
        ("tmpfs", "/tmp", "tmpfs", nosuid_nodev, "mode=1777"),
    ] {
        // The host's `/tmp`, when shared, is already there.
        if target == "/tmp" && is_mount_point(target) {
            continue;
        }
        fs::create_dir_all(target)?;
        mount_fs(source, target, fstype, flags, data)?;
    }
    if init::boxed() {
        for (kept, _) in IN_SIGHT {
            unmount(kept, UnmountFlags::DETACH)?;
            fs::remove_dir(kept)?;
        }
    }
    // Out of the namespace's root cgroup, so it can hand controllers down.
    fs::create_dir_all("/sys/fs/cgroup/init")?;
    fs::write("/sys/fs/cgroup/init/cgroup.procs", "1")?;
    delegate_controllers(Path::new("/sys/fs/cgroup"))?;
    let _ = rustix::system::sethostname(name.as_bytes());
    if init::boot_config()?.trust
        && let Err(error) = trust::take()
    {
        log!("the host's certificates: {error}");
    }

    let program = supervise(name, move || {
        let mut command = Command::new(spec.program[0]);
        command.args(&spec.program[1..]).env("PATH", PATH);
        command
    });
    // Orphans in the environment come to this process: reap them.
    let _ = reaper();
    // No container uses what this deletes, so nothing waits for it.
    std::thread::spawn(crate::hybrid::clean);

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        term.recv().await;
        io::Result::Ok(())
    })?;
    log!("environment {name}: stopping");
    program.stop(Duration::from_secs(20));
    Ok(())
}

/// Whether something is mounted at `path`: it sits on another file system
/// than its parent.
fn is_mount_point(path: &str) -> bool {
    let path = Path::new(path);
    let device = |path: &Path| rustix::fs::stat(path).map(|stat| stat.st_dev).ok();
    match (device(path), path.parent().and_then(device)) {
        (Some(own), Some(parent)) => own != parent,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_docker_s_files_are_on_the_disk() {
        let layer = "/var/lib/docker/containerd/daemon/snapshots/1/fs";
        assert_eq!(
            kept_here(Path::new(layer)),
            Path::new(DATA)
                .join("environments/docker/var-lib-docker/containerd/daemon/snapshots/1/fs")
        );
        assert_eq!(kept_here(Path::new("/tmp/x")), Path::new("/tmp/x"));
    }
}
