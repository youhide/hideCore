//! The guest system's start, as PID 1 (ADR 0011).
//!
//! The kernel mounts the read-only base image as `/` and runs the agent.
//! [`overlay_root`] lays a tmpfs over it, so the system is writable and
//! nothing written survives a reboot, then runs the agent again from there.
//! [`system`] mounts the kernel's filesystems, the base image (the lower
//! layer of every environment), the data disk and the shares.

use std::ffi::CString;
use std::fs;
use std::io::{self, Seek};
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use hidecore_core::guest::BootConfig;
use rustix::mount::{
    MountFlags, MountPropagationFlags, UnmountFlags, mount, mount_change, unmount,
};
use rustix::process::{chroot, pivot_root};

use crate::machine::disk;

/// The agent's own path in the base image.
pub const AGENT: &str = "/sbin/hidecore-guest";

/// Where the base image stays mounted, read-only, once the system runs.
pub const BASE: &str = "/run/base";

/// Where the data disk is mounted.
pub const DATA: &str = "/mnt/data";

/// The network's state, kept by udhcpc: `resolv.conf`.
pub const NETWORK: &str = "/run/network";

/// The sockets for windows on the computer's desktop, in the box (ADR 0040): a folder for each
/// machine, and one for the containers. Not there where windows have no other way yet.
pub const WINDOWS: &str = "/run/windows";

/// The same for X11 programs. Only where the X servers are ours: not in the box.
pub const X11: &str = "/run/x11-sockets";

/// The certificates that the host gave the engine to trust.
pub const TRUST: &str = "/run/trust";

/// Where who holds folders is asked to (`hold.rs`).
pub const HOLD: &str = "/run/held";

/// Where the host's shared folders are mounted in the guest system.
pub const HOST: &str = "/mnt/host";

/// Apple's server calls whoever asks the owner of every file, and checks
/// permissions as the user of the Mac. The option is our kernel's
/// (`guest/kernel/patches`): without it the guest caches one caller's answer
/// for the next one.
const SHARE_OPTIONS: &str = "caller_owns";

/// Where the host's folder `path` is in the guest system.
pub fn shared(path: &str) -> PathBuf {
    Path::new(HOST).join(path.trim_start_matches('/'))
}

/// The device of the base image: the first disk.
const BASE_DEVICE: &str = "/dev/vda";

/// Mounts `fstype` from `source` on `target`, with `data` as its options.
pub fn mount_fs(
    source: &str,
    target: &str,
    fstype: &str,
    flags: MountFlags,
    data: &str,
) -> io::Result<()> {
    let data = CString::new(data).map_err(io::Error::other)?;
    mount(source, target, fstype, flags, Some(data.as_c_str()))
        .map_err(|error| io::Error::other(format!("mounting {fstype} on {target}: {error}")))
}

/// In the box that takes the VM's place on Linux (ADR 0028), how it is set up:
/// what the VM is told on its kernel's command line.
pub const BOXED: &str = "/etc/hidecore-box";

/// Whether this is such a box: there is no kernel of our own, and what is of
/// the kernel is the computer's.
pub fn boxed() -> bool {
    Path::new(BOXED).exists()
}

/// What the daemon wants of the system, in the VM, the box and the
/// environments of either.
pub fn boot_config() -> io::Result<BootConfig> {
    let told = match fs::read_to_string(BOXED) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::read_to_string("/proc/cmdline")?
        }
        told => told?,
    };
    Ok(BootConfig::from_kernel_args(&told))
}

/// Puts a writable tmpfs over the read-only root and runs the agent again
/// from the new root. Returns only if that fails.
pub fn overlay_root() -> io::Error {
    let moved = (|| -> io::Result<()> {
        // pivot_root refuses a shared root.
        mount_change(
            "/",
            MountPropagationFlags::PRIVATE | MountPropagationFlags::REC,
        )?;
        mount_fs("tmpfs", "/mnt", "tmpfs", MountFlags::empty(), "mode=0755")?;
        for dir in ["/mnt/upper", "/mnt/work", "/mnt/root"] {
            fs::create_dir(dir)?;
        }
        mount_fs(
            "overlay",
            "/mnt/root",
            "overlay",
            MountFlags::empty(),
            "lowerdir=/,upperdir=/mnt/upper,workdir=/mnt/work",
        )?;
        fs::create_dir_all("/mnt/root/run/oldroot")?;
        std::env::set_current_dir("/mnt/root")?;
        pivot_root(".", "run/oldroot")?;
        chroot(".")?;
        std::env::set_current_dir("/")?;
        // The overlay holds its own references to its layers.
        unmount("/run/oldroot", UnmountFlags::DETACH)?;
        fs::remove_dir("/run/oldroot")?;
        Ok(())
    })();
    match moved {
        Ok(()) => Command::new(AGENT).arg("agent").exec(),
        Err(error) => error,
    }
}

/// What the kernel lets one user watch, at least. What it allows by itself, by
/// the VM's memory, an editor and a development server on one large project use
/// up, and all containers and machines of the VM count together. Only a watch in
/// use costs memory.
const WATCHES: [(&str, u64); 2] = [
    ("/proc/sys/fs/inotify/max_user_watches", 524_288),
    ("/proc/sys/fs/inotify/max_user_instances", 1024),
];

/// Raises a limit of the kernel, and leaves one that is higher.
fn at_least(file: &Path, least: u64) -> io::Result<()> {
    let now = fs::read_to_string(file)?;
    if now.trim().parse().is_ok_and(|now: u64| now >= least) {
        return Ok(());
    }
    fs::write(file, least.to_string())
}

/// What [`system`] found.
pub struct System {
    /// Whether the data disk is mounted at [`DATA`]: the environments keep
    /// their state there, and do not start without it.
    pub data: bool,
    /// Whether the host shares Rosetta.
    pub rosetta: bool,
}

/// Mounts what the system needs, from the root left by [`overlay_root`].
/// The boot configuration is read once `/proc` is there.
pub fn system() -> io::Result<System> {
    if boxed() {
        // Its launcher made the rest.
        delegate_controllers(Path::new("/sys/fs/cgroup"))?;
        return Ok(System {
            data: true,
            rosetta: false,
        });
    }
    let nosuid_nodev = MountFlags::NOSUID | MountFlags::NODEV;
    let mounts: [(&str, &str, &str, MountFlags, &str); 10] = [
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
            "devtmpfs",
            "/dev",
            "devtmpfs",
            MountFlags::NOSUID,
            "mode=0755",
        ),
        (
            "devpts",
            "/dev/pts",
            "devpts",
            MountFlags::NOSUID | MountFlags::NOEXEC,
            "newinstance,ptmxmode=0666,mode=0620,gid=5",
        ),
        ("shm", "/dev/shm", "tmpfs", nosuid_nodev, "mode=1777"),
        (
            "mqueue",
            "/dev/mqueue",
            "mqueue",
            nosuid_nodev | MountFlags::NOEXEC,
            "",
        ),
        ("tmpfs", "/run", "tmpfs", nosuid_nodev, "mode=0755"),
        ("tmpfs", "/tmp", "tmpfs", nosuid_nodev, "mode=1777"),
        (
            "cgroup2",
            "/sys/fs/cgroup",
            "cgroup2",
            nosuid_nodev | MountFlags::NOEXEC,
            "",
        ),
        (BASE_DEVICE, BASE, "erofs", MountFlags::RDONLY, ""),
    ];
    for (source, target, fstype, flags, data) in mounts {
        fs::create_dir_all(target)?;
        mount_fs(source, target, fstype, flags, data)?;
    }

    for (file, least) in WATCHES {
        if let Err(error) = at_least(Path::new(file), least) {
            log!("{file}: {error}");
        }
    }

    let config = boot_config()?;
    let _ = rustix::system::sethostname(b"hidecore");
    fs::write("/etc/hostname", "hidecore\n")?;
    fs::write(
        "/etc/hosts",
        "127.0.0.1\tlocalhost hidecore\n::1\tlocalhost hidecore\n",
    )?;
    // `/etc/resolv.conf` points here, in the VM and in every environment;
    // udhcpc replaces the file whenever the servers change.
    fs::create_dir_all(NETWORK)?;
    fs::write(Path::new(NETWORK).join("resolv.conf"), "")?;

    // Every controller, for the environments and their containers.
    delegate_controllers(Path::new("/sys/fs/cgroup"))?;

    let data = match mount_data(config.data_device()) {
        Ok(mounted) => mounted,
        Err(error) => {
            log!("data disk: {error}");
            false
        }
    };
    // Whether it was ever formatted is written down on the other one.
    if let Some(device) = config.machines_disk.as_deref().filter(|_| data) {
        disk::attach(device);
    }

    // Under HOST, not at their own paths: the host's `/tmp` is not the
    // guest system's. Environments bind them where the host has them.
    for share in &config.shares {
        let target = shared(&share.path);
        fs::create_dir_all(&target)?;
        match mount_fs(
            &share.tag,
            &target.to_string_lossy(),
            "virtiofs",
            // A file whose owner is whoever asks cannot lend its owner's
            // powers to who runs it.
            MountFlags::NOSUID | MountFlags::NODEV,
            SHARE_OPTIONS,
        ) {
            Ok(()) => log!("share {} at {}", share.tag, share.path),
            Err(error) => log!("share {}: {error}", share.tag),
        }
    }
    Ok(System {
        data,
        rosetta: config.rosetta,
    })
}

/// Mounts the data disk at [`DATA`], formatting it first if it is new: the
/// host creates it as an empty sparse file, since macOS cannot make ext4.
/// Returns whether it is mounted.
fn mount_data(device: &str) -> io::Result<bool> {
    if !Path::new(device).exists() {
        log!("no data disk at {device}: nothing will be kept");
        return Ok(false);
    }
    let reaper = crate::reaper::reaper();
    if is_blank(device)? {
        log!("formatting the new data disk");
        let (exit, _, stderr) =
            reaper.output(std::process::Command::new("/sbin/mkfs.ext4").args([
                "-q",
                "-L",
                "hidecore-data",
                // The disk is a sparse file: what is written once stays on the
                // Mac. A journal of the usual size would fill 1 GB of it, and
                // zeros need no writing where nothing ever was.
                "-J",
                "size=128",
                "-E",
                "nodiscard,assume_storage_prezeroed=1",
                device,
            ]))?;
        if exit.code != Some(0) {
            return Err(io::Error::other(format!("mkfs.ext4: {exit}: {stderr}")));
        }
    } else {
        // Flushes reach the Mac's drive but not its medium (ADR 0012): after
        // a power cut, repair what can be repaired safely before mounting.
        let begin = std::time::Instant::now();
        let (exit, stdout, stderr) =
            reaper.output(std::process::Command::new("/sbin/e2fsck").args(["-p", device]))?;
        match exit.code {
            Some(0) => {}
            Some(1 | 2) => log!("the data disk was repaired: {}", stdout.trim()),
            _ => {
                return Err(io::Error::other(format!(
                    "the data disk has errors e2fsck cannot repair on its own ({exit}): {}",
                    stderr.trim()
                )));
            }
        }
        log!("data disk checked in {} ms", begin.elapsed().as_millis());
    }
    fs::create_dir_all(DATA)?;
    mount_fs(device, DATA, "ext4", MountFlags::NOATIME, "discard")?;
    // What is there works without the rest of the disk.
    match fill_disk(device) {
        Ok(false) => {}
        Ok(true) => log!("the data disk is larger now"),
        Err(error) => log!("the data disk stays at the size it had: {error}"),
    }
    Ok(true)
}

/// Grows the mounted file system to the size of its disk, which the user may
/// have raised. Returns whether it grew.
fn fill_disk(device: &str) -> io::Result<bool> {
    let disk = size_of(device)?;
    let data = fs::File::open(DATA)?;
    let size = || rustix::fs::fstatfs(&data).map(|now| (now.f_bsize as u64, now.f_blocks));
    let (block, before) = size()?;
    crate::sys::grow_ext4(data.as_fd(), disk / block)?;
    Ok(size()?.1 > before)
}

/// How many bytes a disk has.
pub fn size_of(device: &str) -> io::Result<u64> {
    fs::File::open(device)?.seek(io::SeekFrom::End(0))
}

/// How often [`trim_disks`] has work to do.
const TRIM_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Tells the Mac once a day which blocks of the disks nothing uses, so that
/// the images give them back. Mounted with `discard`, a file system says so whenever it
/// frees some, but forgets what it had yet to say when the VM powers off.
pub fn trim_disks() {
    if boxed() {
        return;
    }
    trim(DATA);
    if disk::is_mounted() {
        trim(disk::DISK);
    }
}

fn trim(mounted: &str) {
    let last = Path::new(mounted).join(".trimmed");
    let recent = fs::metadata(&last)
        .and_then(|file| file.modified())
        // A clock that went back is no reason to wait.
        .is_ok_and(|then| then.elapsed().is_ok_and(|since| since < TRIM_EVERY));
    if recent {
        return;
    }
    let begin = std::time::Instant::now();
    let trimmed = crate::reaper::reaper()
        .output(std::process::Command::new("/sbin/fstrim").arg(mounted))
        .and_then(|(exit, _, stderr)| match exit.code {
            Some(0) => fs::write(&last, ""),
            _ => Err(io::Error::other(format!("{exit}: {}", stderr.trim()))),
        });
    match trimmed {
        Ok(()) => log!("{mounted} trimmed in {} ms", begin.elapsed().as_millis()),
        Err(error) => log!("trimming {mounted}: {error}"),
    }
}

/// Whether a disk has never been written: its first MiB is zeros. Anything
/// else, even a filesystem that will not mount, is never formatted.
pub fn is_blank(device: &str) -> io::Result<bool> {
    use std::io::Read;
    let mut start = vec![0; 1024 * 1024];
    fs::File::open(device)?.read_exact(&mut start)?;
    Ok(start.iter().all(|&byte| byte == 0))
}

/// Lets the children of the cgroup at `dir` use every controller it has.
pub fn delegate_controllers(dir: &Path) -> io::Result<()> {
    let controllers = fs::read_to_string(dir.join("cgroup.controllers"))?;
    let enable: Vec<String> = controllers
        .split_whitespace()
        .map(|name| format!("+{name}"))
        .collect();
    if !enable.is_empty() {
        fs::write(dir.join("cgroup.subtree_control"), enable.join(" "))?;
    }
    Ok(())
}

/// Brings the system down: syncs, stops writing to the disks and powers
/// off.
pub fn power_off() -> ! {
    if boxed() {
        if let Ok(data) = fs::File::open(DATA) {
            let _ = rustix::fs::syncfs(&data);
        }
        // Everything in the box ends with its PID 1.
        std::process::exit(0);
    }
    rustix::fs::sync();
    for mounted in [DATA, disk::DISK] {
        let _ = rustix::mount::mount_remount(mounted, MountFlags::RDONLY, "");
    }
    let _ = rustix::system::reboot(rustix::system::RebootCommand::PowerOff);
    // The kernel does not come back from a power off.
    std::process::exit(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_is_raised_and_never_lowered() {
        let folder = tempfile::tempdir().unwrap();
        let limit = folder.path().join("limit");
        for (before, after) in [("8192\n", "1024000"), ("2048000\n", "2048000\n")] {
            fs::write(&limit, before).unwrap();
            at_least(&limit, 1_024_000).unwrap();
            assert_eq!(fs::read_to_string(&limit).unwrap(), after);
        }
        assert!(at_least(&folder.path().join("none"), 1).is_err());
    }
}
