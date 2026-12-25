//! k3s in Docker's environment (ADR 0038, 2): Docker and kubelet have to see each other's
//! mounts and processes. Its root, its mounts and its hostname are its own, so that Docker's
//! system stays as it is, and so is its cgroup.

use std::fs;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::symlink;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use rustix::fs::{CWD, Mode, OFlags, mkdirat, openat};
use rustix::mount::{
    MountFlags, MountPropagationFlags, MoveMountFlags, OpenTreeFlags, UnmountFlags, mount_bind,
    mount_bind_recursive, mount_change, move_mount, open_tree, unmount,
};
use rustix::process::{Pid, PidfdFlags, chroot, pidfd_open, pivot_root};
use rustix::thread::{ThreadNameSpaceType, UnshareFlags, move_into_thread_name_spaces};

use super::{DOOR, KEPT, LINK, NODE, PROGRAM};
use crate::init::{self, BASE, NETWORK, mount_fs};

/// What the cluster keeps, by where k3s and its kubelet have it.
const FOLDERS: [(&str, &str); 5] = [
    ("kubelet", "/var/lib/kubelet"),
    ("rancher", "/var/lib/rancher"),
    // Which pod has which address, and where the pods' logs are: both are of containers that
    // go on when k3s starts again.
    ("cni", "/var/lib/cni"),
    ("log", "/var/log"),
    ("etc", "/etc/rancher"),
];

/// Those that containers of Docker's get folders of.
const SEEN_BY_DOCKER: usize = 2;

const PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin:/opt/k3s/bin";

/// SQLite's file, with what k3s would set and one thing of ours: every write is on the disk
/// before k3s says so. Without it a cluster forgot what it had said yes to when the computer
/// lost power.
const DATABASE: &str = "sqlite:///var/lib/rancher/k3s/server/db/state.db?_journal_mode=WAL\
                        &_busy_timeout=30000&_synchronous=FULL&_txlock=immediate\
                        &_stmt_cache_size=20&cache=shared";

fn arguments(boxed: bool) -> Vec<String> {
    let mut arguments: Vec<String> = [
        "server",
        "--docker",
        "--container-runtime-endpoint=unix:///run/docker.sock",
        "--flannel-backend=host-gw",
        "--disable=traefik,servicelb,metrics-server",
        "--disable-cloud-controller",
        "--disable-helm-controller",
        "--egress-selector-mode=disabled",
        "--write-kubeconfig=/var/lib/rancher/kubeconfig",
        "--write-kubeconfig-name=hidecore",
        // The images are Docker's, and the user's to delete.
        "--kubelet-arg=image-gc-high-threshold=100",
        "--kubelet-arg=eviction-hard=memory.available<50Mi",
        // A node that says nothing is taken for lost, and its pods leave their services. This one
        // was asleep, and who looks at it was too: they are one process.
        "--kube-controller-manager-arg=node-monitor-grace-period=8760h",
    ]
    .map(str::to_owned)
    .into();
    arguments.push(format!("--node-name={NODE}"));
    arguments.push(format!("--node-ip={}", super::ADDRESS));
    arguments.push(format!("--flannel-iface={LINK}"));
    arguments.push(format!("--datastore-endpoint={DATABASE}"));
    if boxed {
        arguments.push("--kubelet-arg=feature-gates=KubeletInUserNamespace=true".to_owned());
    }
    arguments
}

/// The process of Docker's environment that `args` name.
fn docker(args: &[String]) -> io::Result<rustix::fd::OwnedFd> {
    let pid = args.first().and_then(|pid| pid.parse().ok());
    let pid = pid.and_then(Pid::from_raw);
    let pid = pid.ok_or_else(|| io::Error::other("no such process"))?;
    Ok(pidfd_open(pid, PidfdFlags::empty())?)
}

/// Runs k3s until it ends. The first argument is the process of Docker's environment.
pub fn run(args: &[String]) -> io::Result<u8> {
    let docker = docker(args)?;
    let config = init::boot_config()?;
    let boxed = init::boxed();
    // The base image, which Docker's environment has only below a layer of its own.
    let base = open_tree(
        CWD,
        BASE,
        OpenTreeFlags::OPEN_TREE_CLONE | OpenTreeFlags::OPEN_TREE_CLOEXEC,
    )?;
    // This process stays outside of Docker's, whose `/proc` does not have it.
    let proc = openat(
        CWD,
        "/proc",
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let cgroup = super::cgroup();
    fs::create_dir_all(&cgroup)?;
    fs::write(cgroup.join("cgroup.procs"), "0")?;
    move_into_thread_name_spaces(
        docker.as_fd(),
        ThreadNameSpaceType::MOUNT
            | ThreadNameSpaceType::PROCESS_ID
            | ThreadNameSpaceType::INTER_PROCESS_COMMUNICATION
            | ThreadNameSpaceType::CONTROL_GROUP,
    )?;
    std::env::set_current_dir("/")?;

    // In Docker's own mounts: what kubelet mounts for a pod, Docker has to find.
    for (index, (name, place)) in FOLDERS.iter().enumerate() {
        let kept = Path::new(KEPT).join(name);
        fs::create_dir_all(&kept)?;
        if index < SEEN_BY_DOCKER && !is_mounted(&proc, place)? {
            fs::create_dir_all(place)?;
            mount_bind(&kept, *place)?;
        }
    }
    mount_change("/var/lib/kubelet", MountPropagationFlags::SHARED)?;
    let db = Path::new("/var/lib/rancher/k3s/server/db");
    if !db.exists() {
        // k3s makes it only for a database of its own choosing.
        fs::create_dir_all("/var/lib/rancher/k3s/server")?;
        mkdirat(CWD, db, Mode::RWXU)?;
    }

    crate::sys::unshare(UnshareFlags::NEWNS | UnshareFlags::NEWUTS)?;
    rustix::system::sethostname(NODE.as_bytes())?;
    let new = PathBuf::from("/run/kubernetes");
    fs::create_dir_all(&new)?;
    mount_fs("tmpfs", "/run/kubernetes", "tmpfs", MountFlags::empty(), "")?;
    let [lower, upper, work, root] = ["base", "upper", "work", "root"].map(|name| new.join(name));
    for folder in [&lower, &upper, &work, &root] {
        fs::create_dir(folder)?;
    }
    move_mount(
        &base,
        "",
        CWD,
        &lower,
        MoveMountFlags::MOVE_MOUNT_F_EMPTY_PATH,
    )?;
    mount_fs(
        "overlay",
        &root.to_string_lossy(),
        "overlay",
        MountFlags::empty(),
        &format!(
            "lowerdir={},upperdir={},workdir={}",
            lower.display(),
            upper.display(),
            work.display()
        ),
    )?;
    let inside = |path: &str| root.join(path.trim_start_matches('/'));
    for path in ["/proc", "/sys", "/dev", "/var/lib/docker"] {
        fs::create_dir_all(inside(path))?;
        mount_bind_recursive(path, inside(path))?;
    }
    fs::create_dir_all(inside("/run"))?;
    mount_fs(
        "tmpfs",
        &inside("/run").to_string_lossy(),
        "tmpfs",
        MountFlags::NOSUID | MountFlags::NODEV,
        "mode=755",
    )?;
    for (name, place) in &FOLDERS {
        // With what is mounted there already, for pods that run.
        let from = Path::new(place);
        let from = if is_mounted(&proc, place)? {
            from.to_owned()
        } else {
            Path::new(KEPT).join(name)
        };
        fs::create_dir_all(inside(place))?;
        mount_bind_recursive(from, inside(place))?;
    }
    fs::create_dir_all(inside(NETWORK))?;
    mount_bind(NETWORK, inside(NETWORK))?;
    fs::create_dir_all(inside("/opt/k3s"))?;
    mount_bind(super::program(PROGRAM), inside("/opt/k3s"))?;
    fs::write(inside("/run/docker.sock"), "")?;
    mount_bind(DOOR, inside("/run/docker.sock"))?;
    // For the pods with a folder of the computer's: kubelet looks at some before Docker does.
    let mut shares: Vec<&str> = config.shares.iter().map(|share| &*share.path).collect();
    shares.sort_by_key(|path| path.len());
    for path in shares {
        if Path::new(path).is_dir() {
            fs::create_dir_all(inside(path))?;
            mount_bind_recursive(path, inside(path))?;
        }
    }
    fs::write(
        inside("/etc/hosts"),
        format!(
            "127.0.0.1\tlocalhost\n::1\tlocalhost\n{}\t{NODE}\n",
            super::ADDRESS
        ),
    )?;
    if !inside("/etc/mtab").exists() {
        let _ = symlink("/proc/self/mounts", inside("/etc/mtab"));
    }

    fs::create_dir_all(inside("/.old"))?;
    std::env::set_current_dir(&root)?;
    pivot_root(".", ".old")?;
    chroot(".")?;
    std::env::set_current_dir("/")?;
    // First, or what is below goes from Docker's mounts too.
    mount_change(
        "/.old",
        MountPropagationFlags::PRIVATE | MountPropagationFlags::REC,
    )?;
    unmount("/.old", UnmountFlags::DETACH)?;
    fs::remove_dir("/.old")?;

    let status = Command::new("/opt/k3s/bin/k3s")
        .args(arguments(boxed))
        .env_clear()
        .env("PATH", PATH)
        .env("HOME", "/root")
        .status()?;
    let code = status.code().or(status.signal().map(|signal| 128 + signal));
    Ok(code.and_then(|code| u8::try_from(code).ok()).unwrap_or(1))
}

/// Takes away what was mounted for k3s and its pods in Docker's environment, once nothing of
/// either runs.
pub fn clear(args: &[String]) -> io::Result<u8> {
    let docker = docker(args)?;
    // Before the move: this is where the process is told by its number.
    let mounts = OFlags::RDONLY | OFlags::CLOEXEC;
    let table = openat(
        CWD,
        format!("/proc/{}/mountinfo", args[0]),
        mounts,
        Mode::empty(),
    )?;
    let table = io::read_to_string(fs::File::from(table))?;
    move_into_thread_name_spaces(docker.as_fd(), ThreadNameSpaceType::MOUNT)?;
    let mut mounted = mounted_below(&table);
    // The last one first: it is on top, or inside of another.
    mounted.reverse();
    for place in mounted {
        // One may have gone with another.
        let _ = unmount(&*place, UnmountFlags::DETACH);
    }
    for (_, place) in &FOLDERS[..SEEN_BY_DOCKER] {
        match fs::remove_dir(place) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(io::Error::other(format!("{place}: {error}")));
            }
            _ => {}
        }
    }
    Ok(0)
}

/// What is mounted on the folders that Docker sees and below them, in the order it came.
fn mounted_below(table: &str) -> Vec<String> {
    let ours = |place: &str| {
        FOLDERS[..SEEN_BY_DOCKER].iter().any(|(_, ours)| {
            place
                .strip_prefix(ours)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    };
    places(table).filter(|place| ours(place)).collect()
}

/// Where a table such as `/proc/self/mountinfo` has something mounted.
pub fn places(table: &str) -> impl Iterator<Item = String> {
    let places = table.lines().filter_map(|line| line.split(' ').nth(4));
    places.map(plain)
}

/// The kernel writes what would break its table as `\040`.
fn plain(place: &str) -> String {
    let mut bytes = Vec::with_capacity(place.len());
    let mut rest = place.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        let code = after
            .get(..3)
            .and_then(|code| std::str::from_utf8(code).ok());
        match code.and_then(|code| u8::from_str_radix(code, 8).ok()) {
            Some(meant) if byte == b'\\' => {
                bytes.push(meant);
                rest = &after[3..];
            }
            _ => {
                bytes.push(byte);
                rest = after;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `proc` is of the processes this one belongs to.
fn is_mounted(proc: impl AsFd, place: &str) -> io::Result<bool> {
    let table = openat(
        proc,
        "self/mountinfo",
        OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let table = io::read_to_string(fs::File::from(table))?;
    Ok(mounted_below(&table).iter().any(|mounted| mounted == place))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_ours_among_the_mounts() {
        let table = "\
100 1 0:1 / / rw - overlay overlay rw
101 100 8:1 /x /var/lib/docker rw - ext4 /dev/vdb rw
102 100 8:1 /k /var/lib/kubelet rw shared:1 - ext4 /dev/vdb rw
103 102 0:9 / /var/lib/kubelet/pods/1/volumes/a\\040b rw shared:2 - tmpfs tmpfs rw
104 100 8:1 /r /var/lib/rancher rw - ext4 /dev/vdb rw
105 100 8:1 /r /var/lib/rancher2 rw - ext4 /dev/vdb rw
";
        assert_eq!(
            mounted_below(table),
            [
                "/var/lib/kubelet",
                "/var/lib/kubelet/pods/1/volumes/a b",
                "/var/lib/rancher",
            ]
        );
        assert_eq!(plain("/a\\134b\\x"), "/a\\b\\x");
    }

    #[test]
    fn its_database_is_synced_at_each_write() {
        let arguments = arguments(false);
        assert!(
            arguments
                .iter()
                .any(|one| one.contains("_synchronous=FULL&"))
        );
        assert!(
            arguments.iter().all(|one| !one.contains(' ')),
            "{arguments:?}"
        );
    }
}
