//! Changes whose the files of a system are, with all that a change of owner takes
//! away put back: what a machine on Linux needs, whose files have on the disk the
//! IDs that it runs with (ADR 0030).

use std::ffi::CStr;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;

use rustix::fs::{
    AtFlags, Dir, FileType, Gid, Mode, OFlags, Stat, Uid, XattrFlags, chownat, fchmod, fchown,
    fgetxattr, fsetxattr, fstat, open, openat, statat,
};
use rustix::io::Errno;

const CAPABILITIES: &CStr = c"security.capability";

/// Gives every file in `folder`, and it itself, the owner and the group that
/// `whose` says for the ones it has. Follows no link. Nothing else may be at work
/// in there. Done twice it changes nothing more, if `whose` leaves alone what it
/// answered.
pub fn change(folder: &Path, whose: &dyn Fn(u32) -> u32) -> io::Result<()> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let top = open(folder, flags, Mode::empty())?;
    contents(&top, whose)?;
    let stat = fstat(&top)?;
    give(&top, &stat, whose)
}

fn contents(folder: &OwnedFd, whose: &dyn Fn(u32) -> u32) -> io::Result<()> {
    for entry in Dir::read_from(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == c"." || name == c".." {
            continue;
        }
        one(folder, name, whose).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", name.to_string_lossy()))
        })?;
    }
    Ok(())
}

fn one(folder: &OwnedFd, name: &CStr, whose: &dyn Fn(u32) -> u32) -> io::Result<()> {
    let stat = statat(folder, name, AtFlags::SYMLINK_NOFOLLOW)?;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::Directory => {
            let inner = openat(folder, name, flags | OFlags::DIRECTORY, Mode::empty())?;
            contents(&inner, whose)?;
            give(&inner, &stat, whose)
        }
        FileType::RegularFile if changes(&stat, whose).is_some() => {
            // Not one that somebody put in its place, and waits for nobody.
            let file = openat(folder, name, flags | OFlags::NONBLOCK, Mode::empty())?;
            give(&file, &stat, whose)
        }
        _ => {
            if let Some((user, group)) = changes(&stat, whose) {
                chownat(folder, name, user, group, AtFlags::SYMLINK_NOFOLLOW)?;
            }
            Ok(())
        }
    }
}

fn changes(stat: &Stat, whose: &dyn Fn(u32) -> u32) -> Option<(Option<Uid>, Option<Gid>)> {
    let (user, group) = (whose(stat.st_uid), whose(stat.st_gid));
    let same = (user, group) == (stat.st_uid, stat.st_gid);
    (!same).then(|| (Some(Uid::from_raw(user)), Some(Gid::from_raw(group))))
}

fn give(file: &OwnedFd, stat: &Stat, whose: &dyn Fn(u32) -> u32) -> io::Result<()> {
    let Some((user, group)) = changes(stat, whose) else {
        return Ok(());
    };
    let mut capabilities = [0; 64];
    let len = match fgetxattr(file.as_fd(), CAPABILITIES, &mut capabilities[..]) {
        Ok(len) => len,
        Err(Errno::NODATA | Errno::NOTSUP) => 0,
        Err(error) => return Err(error.into()),
    };
    fchown(file, user, group)?;
    // `sudo` without its bit is no `sudo`.
    if stat.st_mode & 0o6000 != 0 {
        fchmod(file, Mode::from_raw_mode(stat.st_mode))?;
    }
    if len > 0 {
        fsetxattr(
            file.as_fd(),
            CAPABILITIES,
            &capabilities[..len],
            XattrFlags::empty(),
        )?;
    }
    Ok(())
}

/// Whether the caller may give files away, which tests ask.
#[doc(hidden)]
pub fn can_give(folder: &Path) -> bool {
    let probe = folder.join(".owner");
    let can = File::create(&probe).is_ok_and(|file| {
        fchown(
            &file,
            Some(Uid::from_raw(70_000)),
            Some(Gid::from_raw(70_000)),
        )
        .is_ok()
    });
    let _ = std::fs::remove_file(probe);
    can
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, lchown, symlink};

    use super::*;

    #[test]
    fn only_the_owner_changes() {
        let place = tempfile::tempdir().unwrap();
        if !can_give(place.path()) {
            eprintln!("skipped: only root gives files away");
            return;
        }
        let (root, outside) = (place.path().join("root"), place.path().join("outside"));
        fs::create_dir_all(root.join("home/deep")).unwrap();
        fs::write(&outside, "").unwrap();
        fs::write(root.join("home/deep/sudo"), "program").unwrap();
        fs::write(root.join("system"), "").unwrap();
        symlink(&outside, root.join("home/link")).unwrap();
        for path in ["home", "home/deep", "home/deep/sudo", "home/link"] {
            lchown(root.join(path), Some(1000), Some(1000)).unwrap();
        }
        let sudo = root.join("home/deep/sudo");
        fs::set_permissions(&sudo, fs::Permissions::from_mode(0o4755)).unwrap();
        // `cap_net_raw+ep`, as `ping` has it.
        let mut raw = vec![1, 0, 0, 2, 0, 0x20, 0, 0];
        raw.resize(20, 0);
        let file = File::open(&sudo).unwrap();
        fsetxattr(&file, CAPABILITIES, &raw, XattrFlags::empty()).unwrap();

        let whose = |id| if id == 1000 { 70_000 } else { id };
        // Twice, as after one that did not come to its end.
        for _ in 0..2 {
            change(&root, &whose).unwrap();
            for path in ["home", "home/deep", "home/deep/sudo", "home/link"] {
                let now = fs::symlink_metadata(root.join(path)).unwrap();
                assert_eq!((now.uid(), now.gid()), (70_000, 70_000), "{path}");
            }
            assert_eq!(fs::metadata(&sudo).unwrap().mode() & 0o7777, 0o4755);
            let mut kept = [0; 64];
            let len = fgetxattr(&file, CAPABILITIES, &mut kept[..]).unwrap();
            assert_eq!(kept[..len], raw);
            assert_eq!(fs::metadata(root.join("system")).unwrap().uid(), 0);
            assert_eq!(fs::metadata(&outside).unwrap().uid(), 0);
        }
    }
}
