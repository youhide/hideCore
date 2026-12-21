//! The guest's only unsafe code (ADR 0011): entering new namespaces, and
//! tying a child's life to its parent's.

#![allow(unsafe_code)]

use std::io;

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
