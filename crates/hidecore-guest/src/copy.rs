//! Copies a folder with all that a system's files are: owners, modes, times,
//! links, attributes and capabilities (ADR 0023).

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;

use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Gid, Mode, OFlags, Stat, Timespec, Timestamps, Uid, XattrFlags,
    chownat, fchmod, fchown, fgetxattr, flistxattr, fsetxattr, futimens, linkat, mkdirat, mknodat,
    open, openat, readlinkat, statat, symlinkat, utimensat,
};

/// What the whole of a copy needs.
struct Copying<'a> {
    top: OwnedFd,
    /// Where it is, from the top: folders of ours, that nobody changes
    /// meanwhile.
    path: Vec<u8>,
    /// What was copied under more than one name, by what it is in the source:
    /// the path of its first copy. Not the folder itself, open: there are
    /// thousands of these.
    links: HashMap<(u64, u64), CString>,
    stop: &'a dyn Fn() -> bool,
    whose: &'a dyn Fn(u32) -> u32,
}

/// Copies what is in `from` into the new folder `to`. Each file belongs there to
/// whom `whose` says for its owner. Gives up when `stop` says so.
pub fn tree(
    from: BorrowedFd,
    to: &Path,
    whose: &dyn Fn(u32) -> u32,
    stop: &dyn Fn() -> bool,
) -> io::Result<()> {
    std::fs::create_dir(to)?;
    let folder = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    // It may be only a path, which cannot be listed.
    let from = openat(from, ".", folder, Mode::empty())?;
    let to = open(to, folder, Mode::empty())?;
    let mut copying = Copying {
        top: to.try_clone()?,
        path: Vec::new(),
        links: HashMap::new(),
        stop,
        whose,
    };
    contents(&from, &to, &mut copying)?;
    dress(&from, &to, &rustix::fs::fstat(&from)?, whose)
}

fn contents(from: &OwnedFd, to: &OwnedFd, copying: &mut Copying<'_>) -> io::Result<()> {
    for entry in Dir::read_from(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == c"." || name == c".." {
            continue;
        }
        if (copying.stop)() {
            return Err(io::Error::other("stopped"));
        }
        let above = copying.path.len();
        if above > 0 {
            copying.path.push(b'/');
        }
        copying.path.extend(name.to_bytes());
        one(from, to, name, copying).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("copying {}: {error}", name.to_string_lossy()),
            )
        })?;
        copying.path.truncate(above);
    }
    Ok(())
}

fn one(from: &OwnedFd, to: &OwnedFd, name: &CStr, copying: &mut Copying<'_>) -> io::Result<()> {
    let stat = statat(from, name, AtFlags::SYMLINK_NOFOLLOW)?;
    let kind = FileType::from_raw_mode(stat.st_mode);
    if kind != FileType::Directory && stat.st_nlink > 1 {
        let same = (stat.st_dev, stat.st_ino);
        if let Some(first) = copying.links.get(&same) {
            linkat(&copying.top, first, to, name, AtFlags::empty())?;
            return Ok(());
        }
        let path = CString::new(copying.path.clone()).expect("names have no zero in them");
        copying.links.insert(same, path);
    }
    let new = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let old = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let hidden = Mode::from_raw_mode(0o600);
    match kind {
        FileType::RegularFile => {
            let source = openat(from, name, old, Mode::empty())?;
            let copy = openat(to, name, new, hidden)?;
            let mut reader = File::from(source);
            let mut writer = File::from(copy);
            io::copy(&mut reader, &mut writer)?;
            dress(&reader.into(), &writer.into(), &stat, copying.whose)
        }
        FileType::Directory => {
            let folder = old | OFlags::DIRECTORY;
            let source = openat(from, name, folder, Mode::empty())?;
            mkdirat(to, name, Mode::from_raw_mode(0o700))?;
            let copy = openat(to, name, folder, Mode::empty())?;
            contents(&source, &copy, copying)?;
            // Last, since what goes into it changes its time.
            dress(&source, &copy, &stat, copying.whose)
        }
        FileType::Symlink => {
            let target = readlinkat(from, name, Vec::new())?;
            symlinkat(&target, to, name)?;
            own(to, name, &stat, copying.whose)
        }
        FileType::Fifo | FileType::Socket => {
            mknodat(to, name, kind, Mode::from_raw_mode(stat.st_mode), 0)?;
            own(to, name, &stat, copying.whose)
        }
        // A machine has no right to devices, and gets its few from outside.
        _ => Ok(()),
    }
}

/// Gives a copy that is open what the original has besides its content.
fn dress(from: &OwnedFd, to: &OwnedFd, stat: &Stat, whose: &dyn Fn(u32) -> u32) -> io::Result<()> {
    let (user, group) = owner(stat, whose);
    fchown(to, user, group)?;
    // A change of owner takes these away: they come after it.
    fchmod(to, Mode::from_raw_mode(stat.st_mode))?;
    attributes(from.as_fd(), to.as_fd())?;
    futimens(to, &times(stat))?;
    Ok(())
}

fn own(folder: &OwnedFd, name: &CStr, stat: &Stat, whose: &dyn Fn(u32) -> u32) -> io::Result<()> {
    let (user, group) = owner(stat, whose);
    chownat(folder, name, user, group, AtFlags::SYMLINK_NOFOLLOW)?;
    utimensat(folder, name, &times(stat), AtFlags::SYMLINK_NOFOLLOW)?;
    Ok(())
}

fn owner(stat: &Stat, whose: &dyn Fn(u32) -> u32) -> (Option<Uid>, Option<Gid>) {
    (
        Some(Uid::from_raw(whose(stat.st_uid))),
        Some(Gid::from_raw(whose(stat.st_gid))),
    )
}

fn times(stat: &Stat) -> Timestamps {
    let time = |seconds: i64, nanos: i64| Timespec {
        tv_sec: seconds,
        tv_nsec: nanos,
    };
    Timestamps {
        last_access: time(stat.st_atime, stat.st_atime_nsec as i64),
        last_modification: time(stat.st_mtime, stat.st_mtime_nsec as i64),
    }
}

fn attributes(from: BorrowedFd, to: BorrowedFd) -> io::Result<()> {
    // The kernel's limits for the names together, and for one value.
    const MOST: usize = 64 << 10;
    let mut names = vec![0; MOST];
    let len = flistxattr(from, &mut names[..])?;
    let mut value = Vec::new();
    for name in names[..len].split(|byte| *byte == 0) {
        if name.is_empty() {
            continue;
        }
        value.resize(MOST, 0);
        let len = fgetxattr(from, name, &mut value[..])?;
        fsetxattr(to, name, &value[..len], XattrFlags::empty())?;
    }
    Ok(())
}

/// Opens a folder by its path, for [`tree`].
pub fn folder(path: &Path) -> io::Result<OwnedFd> {
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    Ok(openat(CWD, path, flags, Mode::empty())?)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    use super::*;

    #[test]
    fn a_copy_is_the_same() {
        let place = tempfile::tempdir().unwrap();
        let from = place.path().join("from");
        fs::create_dir_all(from.join("usr/bin")).unwrap();
        fs::write(from.join("usr/bin/sudo"), "program").unwrap();
        fs::set_permissions(
            from.join("usr/bin/sudo"),
            fs::Permissions::from_mode(0o4755),
        )
        .unwrap();
        fs::hard_link(from.join("usr/bin/sudo"), from.join("sudoedit")).unwrap();
        symlink("/usr/bin", from.join("bin")).unwrap();
        fsetxattr(
            File::open(from.join("usr/bin/sudo")).unwrap(),
            "user.note",
            b"kept",
            XattrFlags::empty(),
        )
        .unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::new(1000, 5);
        let folder_file = File::open(from.join("usr")).unwrap();
        folder_file.set_modified(old).unwrap();

        let to = place.path().join("to");
        let source = folder(&from).unwrap();
        tree(source.as_fd(), &to, &|id| id, &|| false).unwrap();
        let sudo = fs::metadata(to.join("usr/bin/sudo")).unwrap();
        assert_eq!(sudo.mode() & 0o7777, 0o4755);
        assert_eq!(sudo.nlink(), 2);
        assert_eq!(sudo.ino(), fs::metadata(to.join("sudoedit")).unwrap().ino());
        assert_eq!(fs::read(to.join("sudoedit")).unwrap(), b"program");
        assert_eq!(
            fs::read_link(to.join("bin")).unwrap(),
            Path::new("/usr/bin")
        );
        let usr = fs::metadata(to.join("usr")).unwrap();
        assert_eq!(usr.modified().unwrap(), old);
        let mut value = [0; 8];
        let copy = File::open(to.join("sudoedit")).unwrap();
        let len = fgetxattr(&copy, "user.note", &mut value[..]).unwrap();
        assert_eq!(&value[..len], b"kept");

        let given_up = place.path().join("no");
        assert!(tree(source.as_fd(), &given_up, &|id| id, &|| true).is_err());
    }

    #[test]
    fn many_hard_links_keep_nothing_open() {
        let place = tempfile::tempdir().unwrap();
        let from = place.path().join("from");
        for number in 0..100 {
            let folder = from.join(number.to_string());
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("a"), number.to_string()).unwrap();
            fs::hard_link(folder.join("a"), folder.join("b")).unwrap();
        }
        let to = place.path().join("to");
        let source = folder(&from).unwrap();
        let ours = || {
            let open = fs::read_dir("/proc/self/fd").unwrap();
            let links = open.filter_map(|file| fs::read_link(file.ok()?.path()).ok());
            links.filter(|link| link.starts_with(&to)).count()
        };
        // The top twice, a folder, and the file that is written.
        tree(source.as_fd(), &to, &|id| id, &|| ours() > 4).unwrap();
        let last = fs::metadata(to.join("99/b")).unwrap();
        assert_eq!(last.nlink(), 2);
    }
}
