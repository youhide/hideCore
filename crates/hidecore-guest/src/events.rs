//! File events from the Mac (ADR 0015). An edit made on the Mac reaches the
//! guest's files through virtio-fs, but raises no inotify event: the agent
//! makes the guest's kernel raise one, by setting each changed file's mode to
//! the mode it already has. Watchers in containers then see `IN_ATTRIB`.
//!
//! Paths are resolved inside the docker environment, from its root, so they
//! reach the same mount and inode as the containers' bind mounts, whatever
//! symlinks they cross.

use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::Path;

use rustix::fs::{FileType, Mode, OFlags, ResolveFlags, chmod, fstat, openat2};

use crate::environment;

/// Raises an event for every path; returns how many it reached.
pub fn raise(paths: &[String]) -> io::Result<usize> {
    let root = environment::root("docker")?;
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
fn touch(root: &OwnedFd, path: &str) -> io::Result<()> {
    let file = openat2(
        root,
        path,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::IN_ROOT | ResolveFlags::NO_MAGICLINKS,
    )?;
    let stat = fstat(&file)?;
    if FileType::from_raw_mode(stat.st_mode) == FileType::Symlink {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mode = Mode::from_raw_mode(stat.st_mode & 0o7777);
    // An `O_PATH` descriptor takes no `fchmod`: its link in `/proc` does.
    chmod(format!("/proc/self/fd/{}", file.as_raw_fd()), mode)?;
    Ok(())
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
        // Absolute symlinks resolve inside the root, never outside it.
        std::os::unix::fs::symlink("/index.js", dir.path().join("link")).expect("links");
        assert!(touch(&root, "/link").is_err());
    }
}
