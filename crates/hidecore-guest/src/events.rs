//! File events from the Mac (ADR 0015). An edit made on the Mac reaches the
//! guest's files through virtio-fs, but raises no inotify event: the agent
//! makes the guest's kernel raise one, by setting each changed file's mode to
//! the mode it already has. Watchers in containers and machines then see
//! `IN_ATTRIB`.
//!
//! Paths are resolved where the guest system has the host's folders, as if that
//! were the root, so that symlinks lead where they do on the host. The inodes
//! are those that containers and machines have: it is one file system.

use std::ffi::OsStr;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::Path;

use rustix::fs::{
    AtFlags, CWD, FileType, Mode, OFlags, ResolveFlags, chmod, fstat, linkat, open, openat2,
};

use crate::init::{HOST, machines_host};

/// Raises an event for every path; returns how many it reached.
pub fn raise(paths: &[String]) -> io::Result<usize> {
    let raised = raise_in(HOST, paths)?;
    // On another mount of the same files nobody hears of it.
    if machines_host() != HOST {
        raise_in(machines_host(), paths)?;
    }
    Ok(raised)
}

fn raise_in(host: &str, paths: &[String]) -> io::Result<usize> {
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let root = open(host, flags, Mode::empty())?;
    let mut raised = 0;
    for path in paths {
        // A path that is gone (removed, or a rename's old name): its folder,
        // so its watchers read it again.
        let reached = touch(&root, path).is_ok()
            || Path::new(path)
                .parent()
                .is_some_and(|parent| touch(&root, &parent.to_string_lossy()).is_ok());
        if reached {
            raised += 1;
        }
    }
    Ok(raised)
}

/// `chmod` to the mode it has: nothing changes but the event, and the file's
/// change time on the Mac. A symlink has no mode of its own to set: it fails,
/// and its folder gets the event.
pub fn touch(root: &OwnedFd, path: &str) -> io::Result<()> {
    let open = |path: &Path, flags| {
        let flags = flags | OFlags::PATH | OFlags::CLOEXEC;
        let resolve = ResolveFlags::IN_ROOT | ResolveFlags::NO_MAGICLINKS;
        openat2(root, path, flags, Mode::empty(), resolve)
    };
    let path = Path::new(path);
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        ask_again(&open(parent, OFlags::DIRECTORY)?, name);
    }
    let file = open(path, OFlags::NOFOLLOW)?;
    let stat = fstat(&file)?;
    if FileType::from_raw_mode(stat.st_mode) == FileType::Symlink {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mode = Mode::from_raw_mode(stat.st_mode & 0o7777);
    // An `O_PATH` descriptor takes no `fchmod`: its link in `/proc` does.
    chmod(format!("/proc/self/fd/{}", file.as_raw_fd()), mode)?;
    Ok(())
}

/// Has the kernel ask the Mac what a name in `folder` is now. For a second it
/// goes by what it heard last, so of a file that was replaced twice in that time
/// (an editor saves, then a formatter) a watcher would read the one before.
///
/// FUSE always asks for a name that is to be made and must not be there yet. A
/// link to a folder on another file system asks for that, and is never made.
pub fn ask_again(folder: &OwnedFd, name: &OsStr) {
    let _ = linkat(CWD, "/", folder, name, AtFlags::empty());
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn touches_without_changing_the_mode() {
        let dir = tempfile::tempdir().expect("temporary folder");
        let file = dir.path().join("index.js");
        std::fs::write(&file, "1").expect("writes");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).expect("chmod");
        let root = rustix::fs::open(
            dir.path(),
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .expect("opens");
        touch(&root, "/index.js").expect("touches");
        let mode = std::fs::metadata(&file).expect("stat").permissions().mode();
        assert_eq!(mode & 0o7777, 0o640);
        assert!(touch(&root, "/gone.js").is_err());
        // Asking for it did not make it.
        assert!(!dir.path().join("gone.js").exists());
        // Absolute symlinks resolve inside the root, never outside it.
        std::os::unix::fs::symlink("/index.js", dir.path().join("link")).expect("links");
        assert!(touch(&root, "/link").is_err());
    }
}
