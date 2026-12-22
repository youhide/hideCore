//! Single files that containers mount, when the Mac puts another in their place
//! (ADR 0015): an editor that saves atomically does, and so does `git checkout`.
//!
//! A mount holds the file, not its name. Apple's server opens what has the name
//! now, but goes on telling the size of the file that had it, so programs would
//! read the new one cut off. The container therefore gets the new file mounted
//! in place of the old.

use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::Path;
use std::sync::Mutex;

use rustix::fs::{
    FileType, Mode, OFlags, ResolveFlags, StatVfsMountFlags, chmod, fstat, fstatvfs, open, openat,
    openat2,
};
use rustix::mount::{MoveMountFlags, OpenTreeFlags, UnmountFlags, move_mount, open_tree, unmount};
use rustix::thread::{LinkNameSpaceType, UnshareFlags, move_into_link_name_space};

use crate::init::HOST;
use crate::{environment, events, sys};

/// What a container mounts from the Mac.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mounted {
    /// The path on the Mac, as the container named it.
    pub source: String,
    /// Where the container has it.
    pub target: String,
    /// The container's first process, as the docker environment counts them.
    pub pid: i64,
}

/// One at a time: of two that find the same old file, each would take off what
/// the other put there.
static MOUNTING: Mutex<()> = Mutex::new(());

/// Gives the containers the file that each of `paths` is now.
pub fn follow(paths: &[String], mounted: &[Mounted]) {
    for mount in mounted {
        if !paths.contains(&mount.source) {
            continue;
        }
        match follow_one(mount) {
            Ok(()) => {}
            // It was removed, or the container ended.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => log!("{} was replaced: {error}", mount.source),
        }
    }
}

fn follow_one(mount: &Mounted) -> io::Result<()> {
    let _one = MOUNTING.lock().expect("never poisoned");
    let new = newest(&mount.source)?;
    let stat = fstat(&new)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Ok(());
    }
    let tree = clone_mount(&new)?;
    let namespace = openat(
        environment::root("docker")?,
        format!("proc/{}/ns/mnt", mount.pid),
        OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    // On a thread of its own: it stays among the container's mounts until it
    // ends.
    let old = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                sys::unshare(UnshareFlags::FS)?;
                move_into_link_name_space(namespace.as_fd(), Some(LinkNameSpaceType::Mount))?;
                exchange(&tree, (stat.st_dev, stat.st_ino), &mount.target)
            })
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("the mount broke")))
    })?;
    // Who watches the file watches the old one.
    if let Some(old) = old {
        let mode = Mode::from_raw_mode(stat.st_mode & 0o7777);
        chmod(format!("/proc/self/fd/{}", old.as_raw_fd()), mode)?;
    }
    Ok(())
}

/// The file at `path` on the Mac, where symlinks lead, and not as the kernel
/// remembers it.
fn newest(path: &str) -> io::Result<OwnedFd> {
    let flags = OFlags::PATH | OFlags::CLOEXEC;
    let root = open(HOST, flags | OFlags::DIRECTORY, Mode::empty())?;
    let resolve = ResolveFlags::IN_ROOT | ResolveFlags::NO_MAGICLINKS;
    let find = || openat2(&root, path, flags, Mode::empty(), resolve);
    let known = find()?;
    let known = std::fs::read_link(format!("/proc/self/fd/{}", known.as_raw_fd()))?;
    if let (Some(folder), Some(name)) = (known.parent(), known.file_name()) {
        let folder = open(folder, flags | OFlags::DIRECTORY, Mode::empty())?;
        events::ask_again(&folder, name);
    }
    Ok(find()?)
}

/// A mount of what `file` is, attached nowhere.
fn clone_mount(file: &OwnedFd) -> io::Result<OwnedFd> {
    Ok(open_tree(
        file,
        "",
        OpenTreeFlags::OPEN_TREE_CLONE
            | OpenTreeFlags::OPEN_TREE_CLOEXEC
            | OpenTreeFlags::AT_EMPTY_PATH,
    )?)
}

/// Mounts `tree` in place of what is mounted at `target`, unless it is the same
/// file, `new`. Returns the one that was there.
fn exchange(tree: &OwnedFd, new: (u64, u64), target: &str) -> io::Result<Option<OwnedFd>> {
    let target = Path::new(target);
    let top = open(target, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())?;
    let stat = fstat(&top)?;
    // On another file system it is something the container put there.
    if stat.st_dev != new.0 || stat.st_ino == new.1 {
        return Ok(None);
    }
    let has = fstatvfs(&top)?.f_flag;
    let mut limits = 0;
    for (limit, attribute) in [
        (StatVfsMountFlags::RDONLY, libc::MOUNT_ATTR_RDONLY),
        (StatVfsMountFlags::NOSUID, libc::MOUNT_ATTR_NOSUID),
        (StatVfsMountFlags::NODEV, libc::MOUNT_ATTR_NODEV),
        (StatVfsMountFlags::NOEXEC, libc::MOUNT_ATTR_NOEXEC),
    ] {
        if has.contains(limit) {
            limits |= attribute;
        }
    }
    sys::limit_mount(tree.as_fd(), limits, 0)?;
    // To raise an event on it, also where the container may only read.
    let old = clone_mount(&top)?;
    sys::limit_mount(old.as_fd(), 0, libc::MOUNT_ATTR_RDONLY)?;
    // Below the old one, which then goes: there is always one of them.
    move_mount(
        tree,
        "",
        &top,
        "",
        MoveMountFlags::MOVE_MOUNT_F_EMPTY_PATH
            | MoveMountFlags::MOVE_MOUNT_T_EMPTY_PATH
            | MoveMountFlags::MOVE_MOUNT_BENEATH,
    )?;
    unmount(target, UnmountFlags::DETACH)?;
    Ok(Some(old))
}
