//! The guest's only unsafe code (ADRs 0011 and 0023): entering new namespaces,
//! tying a child's life to its parent's, and what rustix has no call for.

#![allow(unsafe_code)]

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};

use rustix::process::Signal;
use rustix::thread::UnshareFlags;

/// Moves the calling process into new namespaces of the kinds in `flags`.
///
/// # Panics
///
/// If `flags` asks for a new file descriptor table (`FILES`), which is the
/// one case rustix guards with `unsafe`.
pub fn unshare(flags: UnshareFlags) -> io::Result<()> {
    assert!(
        !flags.contains(UnshareFlags::FILES),
        "unshare never splits the file descriptor table"
    );
    // SAFETY: rustix makes `unshare` unsafe only because `CLONE_FILES` could
    // leave other threads with descriptors this thread no longer shares. That
    // flag is excluded above; every other namespace kind is safe to enter.
    unsafe { rustix::thread::unshare_unsafe(flags) }.map_err(io::Error::from)
}

/// Makes the process `command` starts receive SIGKILL when its parent dies,
/// so an environment never outlives its launcher.
pub fn die_with_parent(command: &mut tokio::process::Command) {
    // SAFETY: the closure runs in the child between fork and exec, where only
    // async-signal-safe calls are allowed: it makes one system call, prctl,
    // and allocates nothing.
    unsafe {
        command.pre_exec(|| {
            rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::KILL))
                .map_err(io::Error::from)
        });
    }
}

/// The same for a command of the standard library's.
pub fn end_with_parent(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;

    // SAFETY: as in [`die_with_parent`].
    unsafe {
        command.pre_exec(|| {
            rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::KILL))
                .map_err(io::Error::from)
        });
    }
}

/// Makes a mount that is not attached yet show its files with the owners that
/// the user namespace `users` maps them to.
pub fn map_owners(mount: BorrowedFd, users: BorrowedFd) -> io::Result<()> {
    let attributes = libc::mount_attr {
        attr_set: libc::MOUNT_ATTR_IDMAP,
        attr_clr: 0,
        propagation: 0,
        userns_fd: users.as_raw_fd() as u64,
    };
    // SAFETY: the path is a C string and the attributes are a `mount_attr` of
    // the size that is passed; both outlive the call, which keeps neither. The
    // descriptors are borrowed, so they are open.
    let result = unsafe {
        libc::syscall(
            libc::SYS_mount_setattr,
            mount.as_raw_fd(),
            c"".as_ptr(),
            libc::AT_EMPTY_PATH,
            &raw const attributes,
            size_of::<libc::mount_attr>(),
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The one that asks busybox's init.
pub const POWER_OFF: Signal = Signal::USR2;

/// The signal that asks systemd, as PID 1, to shut down: `SIGRTMIN+3`, by the
/// numbers glibc has, whatever our own libc keeps for itself.
pub const HALT: Signal = {
    // SAFETY: 37 is a real-time signal of Linux's, not 0. No handler for it is
    // set here: it is only sent.
    unsafe { Signal::from_raw_unchecked(37) }
};
