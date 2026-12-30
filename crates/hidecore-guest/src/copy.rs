//! Copies a folder with all that a system's files are: owners, modes, times,
//! links, attributes and capabilities (ADR 0023). Where the disk can have the same blocks in
//! two files it does (ADR 0037), and holes stay holes.

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;

use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Gid, IFlags, Mode, OFlags, SeekFrom as To, Stat, Timespec,
    Timestamps, Uid, XattrFlags, chmodat, chownat, fchmod, fchown, fgetxattr, flistxattr,
    fsetxattr, futimens, ioctl_ficlone, ioctl_getflags, ioctl_setflags, linkat, mkdirat, mknodat,
    open, openat, readlinkat, seek, statat, symlinkat, utimensat,
};
use rustix::io::Errno;

/// How deep folders may be nested in what is copied or read, which goes by recursion. No path
/// that a program can use is as long, and yet some make such folders one step at a time.
const DEEPEST: usize = 500;

/// Between two looks whether to stop, in a large file.
const PIECE: u64 = 16 << 20;

/// What the whole of a copy needs.
struct Copying<'a> {
    top: OwnedFd,
    /// Where it is, from the top: folders of ours, that nobody changes
    /// meanwhile.
    path: Vec<u8>,
    depth: usize,
    /// What was copied under more than one name, by what it is in the source:
    /// the path of its first copy. Not the folder itself, open: there are
    /// thousands of these.
    links: HashMap<(u64, u64), CString>,
    how: &'a How<'a>,
}

/// What differs between one copy and another.
#[derive(Clone, Copy)]
pub struct How<'a> {
    /// Whom a file belongs to there, by its owner here.
    pub whose: &'a dyn Fn(u32) -> u32,
    /// Whether to give up.
    pub stop: &'a dyn Fn() -> bool,
    /// Is told what more was copied, as it goes.
    pub count: &'a dyn Fn(Amount),
    pub devices: Devices<'a>,
}

/// What becomes of the files that lead to a device.
#[derive(Clone, Copy)]
pub enum Devices<'a> {
    /// A machine has no right to devices, and gets its few from outside.
    LeftOut,
    /// They are made, and this is told of each that the system does not let us make.
    Made(&'a dyn Fn()),
}

/// How much was copied, or is to be.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Amount {
    pub files: u64,
    /// What they take on the disk, which is less than their length if they have holes.
    pub bytes: u64,
}

impl std::ops::AddAssign for Amount {
    fn add_assign(&mut self, more: Self) {
        self.files += more.files;
        self.bytes += more.bytes;
    }
}

/// Copies what is in `from` into the new folder `to`. Each file belongs there to
/// whom `whose` says for its owner. Gives up when `stop` says so.
pub fn tree(
    from: BorrowedFd,
    to: &Path,
    whose: &dyn Fn(u32) -> u32,
    stop: &dyn Fn() -> bool,
) -> io::Result<()> {
    let how = How {
        whose,
        stop,
        count: &|_| (),
        devices: Devices::LeftOut,
    };
    counted(from, to, &how)
}

/// [`tree`], with more to say about it.
pub fn counted(from: BorrowedFd, to: &Path, how: &How) -> io::Result<()> {
    std::fs::create_dir(to)?;
    let folder = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    // It may be only a path, which cannot be listed.
    let from = openat(from, ".", folder, Mode::empty())?;
    let to = open(to, folder, Mode::empty())?;
    let mut copying = Copying {
        top: to.try_clone()?,
        path: Vec::new(),
        depth: 0,
        links: HashMap::new(),
        how,
    };
    if let Err(error) = contents(&from, &to, &mut copying) {
        let file = String::from_utf8_lossy(&copying.path);
        return Err(if (how.stop)() || file.is_empty() {
            error
        } else {
            io::Error::new(error.kind(), format!("copying {file}: {error}"))
        });
    }
    let stat = rustix::fs::fstat(&from)?;
    dress(&from, &to, &stat, how.whose)?;
    (how.count)(Amount::of(&stat));
    Ok(())
}

impl Amount {
    fn of(stat: &Stat) -> Self {
        /// What the kernel counts in, whatever the disk's own blocks are.
        const BLOCK: u64 = 512;
        Self {
            files: 1,
            bytes: stat.st_blocks as u64 * BLOCK,
        }
    }
}

/// Reads all files of a folder once, so that they are in memory. What cannot be read is passed
/// over: something may be at work there.
pub fn read(folder: &Path, stop: &dyn Fn() -> bool) -> io::Result<()> {
    read_in(&self::folder(folder)?, 0, &mut vec![0; 1 << 20], stop)
}

fn read_in(
    folder: &OwnedFd,
    depth: usize,
    buffer: &mut [u8],
    stop: &dyn Fn() -> bool,
) -> io::Result<()> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let folder = openat(folder, ".", flags | OFlags::DIRECTORY, Mode::empty())?;
    for entry in Dir::read_from(&folder)?.flatten() {
        let name = entry.file_name();
        if name == c"." || name == c".." {
            continue;
        }
        if stop() {
            return Err(io::Error::other("stopped"));
        }
        match entry.file_type() {
            FileType::Directory if depth < DEEPEST => {
                if let Ok(inner) = openat(&folder, name, flags | OFlags::DIRECTORY, Mode::empty()) {
                    read_in(&inner, depth + 1, buffer, stop)?;
                }
            }
            FileType::RegularFile => {
                let Ok(file) = openat(&folder, name, flags, Mode::empty()) else {
                    continue;
                };
                let mut file = File::from(file);
                let mut at = 0;
                // Not its holes, which would take memory for nothing.
                while let Ok(data) = seek(&file, To::Data(at)) {
                    let hole = seek(&file, To::Hole(data)).unwrap_or(u64::MAX);
                    at = data;
                    while at < hole && file.seek(SeekFrom::Start(at)).is_ok() {
                        if stop() {
                            return Err(io::Error::other("stopped"));
                        }
                        match file.read(buffer) {
                            Ok(read @ 1..) => at += read as u64,
                            _ => break,
                        }
                    }
                    if at == data {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// What [`counted`] will tell of a folder, all in all. Files that go away meanwhile are not
/// missed: something may be at work there.
pub fn measure(folder: &Path, stop: &dyn Fn() -> bool) -> io::Result<Amount> {
    let mut all = Amount::default();
    let folder = open(folder, FOLDER, Mode::empty())?;
    measure_in(&folder, &mut HashSet::new(), &mut all, stop)?;
    all += Amount::of(&rustix::fs::fstat(&folder)?);
    Ok(all)
}

const FOLDER: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// A folder on the way down to where [`measure_in`] is.
struct Level {
    /// In the folder above.
    name: CString,
    /// Which folder it is, to know it again.
    id: (u64, u64),
    /// The folders in it that are still to be measured.
    waiting: Vec<CString>,
}

/// Without recursion, and with only the deepest folder open besides the top: folders may be
/// nested without end by programs that are not trusted.
fn measure_in(
    top: &OwnedFd,
    links: &mut HashSet<(u64, u64)>,
    all: &mut Amount,
    stop: &dyn Fn() -> bool,
) -> io::Result<()> {
    let mut levels = vec![Level {
        name: CString::default(),
        id: id(&rustix::fs::fstat(top)?),
        waiting: measure_files(top, links, all, stop)?,
    }];
    // The deepest level's folder, if that is not the top.
    let mut open: Option<OwnedFd> = None;
    while let Some(level) = levels.last_mut() {
        let Some(name) = level.waiting.pop() else {
            levels.pop();
            open = back(top, open, &mut levels, stop)?;
            continue;
        };
        let above = open.as_ref().unwrap_or(top);
        let folder = match openat(above, &name, FOLDER, Mode::empty()) {
            Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => continue,
            folder => folder?,
        };
        let stat = rustix::fs::fstat(&folder)?;
        *all += Amount::of(&stat);
        levels.push(Level {
            name,
            id: id(&stat),
            waiting: measure_files(&folder, links, all, stop)?,
        });
        open = Some(folder);
    }
    Ok(())
}

/// Counts what is in `folder` except the folders, and returns the names of those.
fn measure_files(
    folder: &OwnedFd,
    links: &mut HashSet<(u64, u64)>,
    all: &mut Amount,
    stop: &dyn Fn() -> bool,
) -> io::Result<Vec<CString>> {
    let mut folders = Vec::new();
    for entry in Dir::read_from(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == c"." || name == c".." {
            continue;
        }
        if stop() {
            return Err(io::Error::other("stopped"));
        }
        let stat = match statat(folder, name, AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT) => continue,
            stat => stat?,
        };
        if FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
            folders.push(name.to_owned());
        } else if stat.st_nlink == 1 || links.insert(id(&stat)) {
            // Not another name of what was counted.
            *all += Amount::of(&stat);
        }
    }
    Ok(folders)
}

/// Opens the folder of the last level, coming from `gone`, a folder in it. `None` is the top.
/// Levels that are not where they were any more are dropped.
fn back(
    top: &OwnedFd,
    gone: Option<OwnedFd>,
    levels: &mut Vec<Level>,
    stop: &dyn Fn() -> bool,
) -> io::Result<Option<OwnedFd>> {
    if levels.len() <= 1 {
        return Ok(None);
    }
    let wanted = levels[levels.len() - 1].id;
    // No path, which might be too long. It may lead elsewhere if a folder was moved.
    if let Some(gone) = gone
        && let Ok(above) = openat(&gone, c"..", FOLDER, Mode::empty())
        && id(&rustix::fs::fstat(&above)?) == wanted
    {
        return Ok(Some(above));
    }
    // By the names then, from the top.
    let mut open: Option<OwnedFd> = None;
    for depth in 1..levels.len() {
        if stop() {
            return Err(io::Error::other("stopped"));
        }
        let above = open.as_ref().unwrap_or(top);
        let folder = match openat(above, &levels[depth].name, FOLDER, Mode::empty()) {
            Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => None,
            folder => Some(folder?),
        };
        match folder {
            Some(folder) if id(&rustix::fs::fstat(&folder)?) == levels[depth].id => {
                open = Some(folder);
            }
            _ => {
                levels.truncate(depth);
                break;
            }
        }
    }
    Ok(open)
}

fn id(stat: &Stat) -> (u64, u64) {
    (stat.st_dev, stat.st_ino)
}

fn contents(from: &OwnedFd, to: &OwnedFd, copying: &mut Copying<'_>) -> io::Result<()> {
    if copying.depth > DEEPEST {
        return Err(io::Error::other("too many folders inside each other"));
    }
    for entry in Dir::read_from(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == c"." || name == c".." {
            continue;
        }
        if (copying.how.stop)() {
            return Err(io::Error::other("stopped"));
        }
        let above = copying.path.len();
        if above > 0 {
            copying.path.push(b'/');
        }
        copying.path.extend(name.to_bytes());
        if let Err(error) = one(from, to, name, copying) {
            // Not in the words of the file it was at.
            if (copying.how.stop)() {
                return Err(io::Error::other("stopped"));
            }
            // The path stays as it is, to say which file it was.
            return Err(error);
        }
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
            let (source, copy) = content(source, copy, &stat, copying)?;
            dress(&source, &copy, &stat, copying.how.whose)
        }
        FileType::Directory => {
            let folder = old | OFlags::DIRECTORY;
            let source = openat(from, name, folder, Mode::empty())?;
            mkdirat(to, name, Mode::from_raw_mode(0o700))?;
            let copy = openat(to, name, folder, Mode::empty())?;
            // What is made in it later is as in the original. No disk but Btrfs knows of it.
            let _ = overwritten_as(&source, &copy);
            copying.depth += 1;
            contents(&source, &copy, copying)?;
            copying.depth -= 1;
            // Last, since what goes into it changes its time.
            dress(&source, &copy, &stat, copying.how.whose)?;
            (copying.how.count)(Amount::of(&stat));
            Ok(())
        }
        FileType::Symlink => {
            let target = readlinkat(from, name, Vec::new())?;
            symlinkat(&target, to, name)?;
            (copying.how.count)(Amount::of(&stat));
            own(to, name, &stat, copying.how.whose)
        }
        // A character device without a number is none: with it overlayfs, so also the Docker in a
        // machine, says that a file below is gone.
        FileType::Fifo | FileType::Socket | FileType::CharacterDevice if stat.st_rdev == 0 => {
            mknodat(to, name, kind, Mode::from_raw_mode(stat.st_mode), 0)?;
            (copying.how.count)(Amount::of(&stat));
            own(to, name, &stat, copying.how.whose)?;
            // Without what the umask took. It is no link: we just made it.
            Ok(chmodat(
                to,
                name,
                Mode::from_raw_mode(stat.st_mode),
                AtFlags::empty(),
            )?)
        }
        FileType::CharacterDevice | FileType::BlockDevice => {
            let made = match copying.how.devices {
                Devices::LeftOut => false,
                Devices::Made(left_out) => {
                    let mode = Mode::from_raw_mode(stat.st_mode);
                    match mknodat(to, name, kind, mode, stat.st_rdev) {
                        Err(Errno::PERM) => {
                            left_out();
                            false
                        }
                        made => made.map(|()| true)?,
                    }
                }
            };
            if !made {
                // There is nothing that another name of it could be linked to.
                copying.links.remove(&(stat.st_dev, stat.st_ino));
                return Ok(());
            }
            (copying.how.count)(Amount::of(&stat));
            own(to, name, &stat, copying.how.whose)?;
            // Without what the umask took. It is no link: we just made it.
            Ok(chmodat(
                to,
                name,
                Mode::from_raw_mode(stat.st_mode),
                AtFlags::empty(),
            )?)
        }
        _ => Ok(()),
    }
}

/// Has the new file `to` have the content of `from`, and returns both.
fn content(
    from: OwnedFd,
    to: OwnedFd,
    stat: &Stat,
    copying: &Copying<'_>,
) -> io::Result<(OwnedFd, OwnedFd)> {
    let all = Amount::of(stat);
    if stat.st_size == 0 || clone(&from, &to).is_ok() {
        (copying.how.count)(all);
        return Ok((from, to));
    }
    let (mut reader, mut writer) = (File::from(from), File::from(to));
    let length = stat.st_size as u64;
    let (mut at, mut told) = (0, 0);
    while at < length {
        let data = match seek(&reader, To::Data(at)) {
            Ok(data) => data,
            // Only a hole from here on.
            Err(Errno::NXIO) => break,
            // One that knows of no holes.
            Err(_) => at,
        };
        let hole = seek(&reader, To::Hole(data)).unwrap_or(length);
        let end = hole.min(data + PIECE);
        reader.seek(SeekFrom::Start(data))?;
        writer.seek(SeekFrom::Start(data))?;
        let copied = io::copy(&mut (&mut reader).take(end - data), &mut writer)?;
        if copied == 0 {
            break;
        }
        at = data + copied;
        // What it takes may be more than it has, or less.
        let now = copied.min(all.bytes - told);
        told += now;
        (copying.how.count)(Amount {
            files: 0,
            bytes: now,
        });
        if (copying.how.stop)() {
            return Err(io::Error::other("stopped"));
        }
    }
    // It may end in a hole.
    writer.set_len(length)?;
    (copying.how.count)(Amount {
        files: 1,
        bytes: all.bytes - told,
    });
    Ok((reader.into(), writer.into()))
}

/// Has the empty file `to` have the same blocks as `from`.
fn clone(from: &OwnedFd, to: &OwnedFd) -> rustix::io::Result<()> {
    match ioctl_ficlone(to, from) {
        // Btrfs shares blocks only between files that it overwrites in the same way.
        Err(Errno::INVAL) if overwritten_as(from, to)? => ioctl_ficlone(to, from),
        cloned => cloned,
    }
}

/// Has the disk write over the blocks of `to` in place if it does so with those of `from`, and
/// not if not: `chattr +C`. Whether that is a change.
fn overwritten_as(from: &OwnedFd, to: &OwnedFd) -> rustix::io::Result<bool> {
    let in_place = ioctl_getflags(from)? & IFlags::NOCOW;
    let now = ioctl_getflags(to)?;
    if now & IFlags::NOCOW == in_place {
        return Ok(false);
    }
    ioctl_setflags(to, (now - IFlags::NOCOW) | in_place)?;
    Ok(true)
}

/// Gives a copy that is open what the original has besides its content.
fn dress(from: &OwnedFd, to: &OwnedFd, stat: &Stat, whose: &dyn Fn(u32) -> u32) -> io::Result<()> {
    let (user, group) = owner(stat, whose);
    fchown(to, user, group)?;
    // A change of owner takes these away: they come after it.
    fchmod(to, Mode::from_raw_mode(stat.st_mode))?;
    attributes(from.as_fd(), to.as_fd(), whose)?;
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

fn attributes(from: BorrowedFd, to: BorrowedFd, whose: &dyn Fn(u32) -> u32) -> io::Result<()> {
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
        if name.starts_with(b"system.posix_acl_") {
            change_users(&mut value[..len], whose);
        } else if name == b"security.capability" {
            change_root(&mut value[..len], whose);
        }
        fsetxattr(to, name, &value[..len], XattrFlags::empty())?;
    }
    Ok(())
}

/// Has an access list, as the kernel gives it out, name others in the place of its users and
/// groups.
fn change_users(list: &mut [u8], whose: &dyn Fn(u32) -> u32) {
    // A version, and then for each a tag, what it may, and who it is, if it is for one.
    const VERSION: usize = 4;
    const USER: u16 = 0x02;
    const GROUP: u16 = 0x08;
    let Some(entries) = list.get_mut(VERSION..) else {
        return;
    };
    for entry in entries.as_chunks_mut::<8>().0 {
        let tag = u16::from_le_bytes([entry[0], entry[1]]);
        if tag == USER || tag == GROUP {
            let id = u32::from_le_bytes([entry[4], entry[5], entry[6], entry[7]]);
            entry[4..].copy_from_slice(&whose(id).to_le_bytes());
        }
    }
}

/// The same for a program's capabilities, which one kind of them has for the machines of one
/// root only.
fn change_root(capability: &mut [u8], whose: &dyn Fn(u32) -> u32) {
    const REVISION: u8 = 3;
    if let [_, _, _, REVISION, .., a, b, c, d] = capability {
        let root = whose(u32::from_le_bytes([*a, *b, *c, *d]));
        [*a, *b, *c, *d] = root.to_le_bytes();
    }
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

    use rustix::process::{Resource, getrlimit, setrlimit};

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
    fn holes_stay_holes_and_all_is_counted() {
        use std::os::unix::fs::FileExt;

        let place = tempfile::tempdir().unwrap();
        let from = place.path().join("from");
        fs::create_dir(&from).unwrap();
        let sparse = File::create(from.join("sparse")).unwrap();
        // Data in the middle, and a hole at both ends.
        sparse.write_all_at(&[7; 5000], 40 << 20).unwrap();
        sparse.set_len(100 << 20).unwrap();
        fs::write(from.join("large"), vec![1; 20 << 20]).unwrap();
        fs::hard_link(from.join("large"), from.join("same")).unwrap();
        fs::write(from.join("empty"), "").unwrap();
        // Nobody needs a right to make one of these.
        let whiteout = from.join("gone");
        mknodat(CWD, &whiteout, FileType::CharacterDevice, Mode::empty(), 0)
            .expect("any disk but an overlayfs: elsewhere, set TMPDIR");
        rustix::fs::sync();

        let to = place.path().join("to");
        let copied = std::cell::Cell::new(Amount::default());
        let count = |more| {
            let mut all = copied.get();
            all += more;
            copied.set(all);
        };
        let source = folder(&from).unwrap();
        let how = How {
            whose: &|id| id,
            stop: &|| false,
            count: &count,
            devices: Devices::LeftOut,
        };
        counted(source.as_fd(), &to, &how).unwrap();
        // The folder itself, and one of the two names.
        assert_eq!(copied.get().files, 5);
        assert_eq!(copied.get(), measure(&from, &|| false).unwrap());

        let copy = fs::metadata(to.join("sparse")).unwrap();
        assert_eq!(copy.len(), 100 << 20);
        assert!(copy.blocks() * 512 < 1 << 20, "{} blocks", copy.blocks());
        let same =
            |name: &str| fs::read(from.join(name)).unwrap() == fs::read(to.join(name)).unwrap();
        assert!(same("sparse") && same("large") && same("empty"));
        let gone = fs::symlink_metadata(to.join("gone")).unwrap();
        assert_eq!((gone.mode() & 0o170_000, gone.rdev()), (0o020_000, 0));
    }

    /// `TMPDIR` has to be on a Btrfs, or there is nothing to see: `chattr +C` is of that alone.
    #[test]
    fn files_that_are_overwritten_in_place_are_cloned_too() {
        let place = tempfile::tempdir().unwrap();
        let from = place.path().join("from");
        for folder in ["in-place", "other"] {
            fs::create_dir_all(from.join(folder)).unwrap();
        }
        let is_in_place = |path: &Path| {
            let file = File::open(path).unwrap();
            ioctl_getflags(&file).is_ok_and(|flags| flags.contains(IFlags::NOCOW))
        };
        let folder = File::open(from.join("in-place")).unwrap();
        if ioctl_setflags(&folder, IFlags::NOCOW).is_err() {
            return;
        }
        fs::write(from.join("in-place/one"), vec![1; 5 << 20]).unwrap();
        fs::write(from.join("other/one"), vec![2; 5 << 20]).unwrap();
        // One of each that is not as its folder is.
        for (path, flags) in [
            ("other/two", IFlags::NOCOW),
            ("in-place/two", IFlags::empty()),
        ] {
            let file = File::create(from.join(path)).unwrap();
            ioctl_setflags(&file, flags).unwrap();
            fs::write(from.join(path), vec![3; 5 << 20]).unwrap();
        }
        rustix::fs::sync();

        let to = place.path().join("to");
        let before = rustix::fs::statvfs(place.path()).unwrap().f_bfree;
        let source = super::folder(&from).unwrap();
        tree(source.as_fd(), &to, &|id| id, &|| false).unwrap();
        rustix::fs::sync();
        let after = rustix::fs::statvfs(place.path()).unwrap();
        let takes = (before - after.f_bfree) * after.f_frsize;
        assert!(takes < 5 << 20, "{takes} bytes");
        for path in [
            "in-place",
            "in-place/one",
            "in-place/two",
            "other",
            "other/one",
            "other/two",
        ] {
            assert_eq!(
                is_in_place(&from.join(path)),
                is_in_place(&to.join(path)),
                "{path}"
            );
        }
        assert_eq!(fs::read(to.join("in-place/two")).unwrap(), vec![3; 5 << 20]);
    }

    #[test]
    fn devices_are_made_where_that_is_asked_for() {
        let place = tempfile::tempdir().unwrap();
        let from = place.path().join("from");
        fs::create_dir(&from).unwrap();
        let mode = Mode::from_raw_mode(0o666);
        let null = rustix::fs::makedev(1, 3);
        mknodat(CWD, from.join("pipe"), FileType::Fifo, mode, 0).unwrap();
        if mknodat(
            CWD,
            from.join("null"),
            FileType::CharacterDevice,
            mode,
            null,
        )
        .is_err()
        {
            // Nobody but root may.
            return;
        }
        for name in ["null", "pipe"] {
            // Whatever the user's files are made with.
            fs::set_permissions(from.join(name), fs::Permissions::from_mode(0o666)).unwrap();
        }
        fs::hard_link(from.join("null"), from.join("same")).unwrap();
        let source = folder(&from).unwrap();
        let missing = std::cell::Cell::new(0);
        let more = || missing.set(missing.get() + 1);
        let copy = |to: &str, devices| {
            let to = place.path().join(to);
            let how = How {
                whose: &|id| id,
                stop: &|| false,
                count: &|_| (),
                devices,
            };
            counted(source.as_fd(), &to, &how).unwrap();
            to
        };
        let to = copy("to", Devices::Made(&more));
        let made = fs::metadata(to.join("null")).unwrap();
        assert_eq!(
            (made.rdev(), made.mode(), made.nlink()),
            (null, 0o020_666, 2)
        );
        assert_eq!(fs::metadata(to.join("pipe")).unwrap().mode(), 0o010_666);
        let without = copy("without", Devices::LeftOut);
        assert_eq!(fs::read_dir(without).unwrap().count(), 1);
        assert_eq!(missing.get(), 0);
    }

    #[test]
    fn access_lists_name_the_new_users() {
        let entry = |tag: u16, id: u32| {
            let mut entry = tag.to_le_bytes().to_vec();
            entry.extend([7, 0]);
            entry.extend(id.to_le_bytes());
            entry
        };
        // The owner, a user, a group and the rest.
        let list = |user, group| {
            let none = u32::MAX;
            let entries = [(1, none), (2, user), (8, group), (0x20, none)];
            let entries = entries.into_iter().flat_map(|(tag, id)| entry(tag, id));
            [2, 0, 0, 0].into_iter().chain(entries).collect::<Vec<_>>()
        };
        let mut changed = list(1000, 4);
        change_users(&mut changed, &|id| id + 65_536);
        assert_eq!(changed, list(66_536, 65_540));

        // As `setcap` in a machine writes it, and as it is for every root.
        let mut own = [
            vec![1, 0, 0, 3],
            vec![9; 16],
            65_536_u32.to_le_bytes().into(),
        ]
        .concat();
        change_root(&mut own, &|id| id * 2);
        assert_eq!(own[..20], [vec![1, 0, 0, 3], vec![9; 16]].concat());
        assert_eq!(own[20..], 131_072_u32.to_le_bytes());
        let mut every = [vec![1, 0, 0, 2], vec![9; 16]].concat();
        let as_before = every.clone();
        change_root(&mut every, &|id| id * 2);
        assert_eq!(every, as_before);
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

    /// A chain of folders, made step by step: its path would be too long. Beside each folder
    /// of it are a file and an empty folder.
    fn chain(top: &Path, depth: usize) {
        let mut folder = open(top, FOLDER, Mode::empty()).unwrap();
        let mode = Mode::from_raw_mode(0o700);
        for _ in 0..depth {
            mkdirat(&folder, "d", mode).unwrap();
            mkdirat(&folder, "e", mode).unwrap();
            let new = OFlags::WRONLY | OFlags::CREATE | OFlags::CLOEXEC;
            openat(&folder, "f", new, mode).unwrap();
            folder = openat(&folder, "d", FOLDER, Mode::empty()).unwrap();
        }
    }

    fn on_a_small_stack(run: impl FnOnce() + Send) {
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(256 << 10)
                .spawn_scoped(scope, run)
                .unwrap();
        });
    }

    #[test]
    fn very_deep_folders_are_measured_and_removed() {
        const DEPTH: usize = 20_000;
        let place = tempfile::tempdir().unwrap();
        let top = place.path().join("top");
        fs::create_dir(&top).unwrap();
        chain(&top, DEPTH);
        on_a_small_stack(|| {
            let (calls, most) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
            let watch = || {
                calls.set(calls.get() + 1);
                if calls.get() % 1000 == 0 {
                    let open = fs::read_dir("/proc/self/fd").unwrap().count();
                    most.set(most.get().max(open));
                }
                false
            };
            // The top, and at each level a file and two folders.
            let all = measure(&top, &watch).unwrap();
            assert_eq!(all.files, 3 * DEPTH as u64 + 1);
            assert_eq!(calls.get(), 3 * DEPTH);
            // Other tests have some open too.
            assert!(most.get() < 500, "{} open", most.get());
            crate::remove::remove_all(&top).unwrap();
        });
        assert!(!top.exists());
    }

    #[test]
    fn folders_that_are_too_deep_are_no_copy() {
        // A copy has a few files open for each level. The agent may have many more than these.
        let mut files = getrlimit(Resource::Nofile);
        let most = files.maximum.map_or(8192, |most| most.min(8192));
        files.current = files.current.map(|now| now.max(most));
        setrlimit(Resource::Nofile, files).unwrap();
        let place = tempfile::tempdir().unwrap();
        let copied = |depth| {
            let (from, to) = (place.path().join("from"), place.path().join("to"));
            fs::create_dir(&from).unwrap();
            chain(&from, depth);
            // As much as a thread has that is asked for no more.
            let small = std::thread::Builder::new().stack_size(2 << 20);
            let copied = std::thread::scope(|scope| {
                let copy = || {
                    read(&from, &|| false).unwrap();
                    tree(folder(&from)?.as_fd(), &to, &|id| id, &|| false)
                };
                small.spawn_scoped(scope, copy).unwrap().join().unwrap()
            });
            if copied.is_ok() {
                let all = |folder| measure(folder, &|| false).unwrap();
                assert_eq!(all(&to).files, all(&from).files);
            }
            crate::remove::remove_all(&from).unwrap();
            crate::remove::remove_all(&to).unwrap();
            copied
        };
        copied(DEEPEST).unwrap();
        let why = copied(DEEPEST + 1).unwrap_err().to_string();
        assert!(why.ends_with("too many folders inside each other"), "{why}");
    }

    #[test]
    fn all_that_is_in_a_tree_is_counted_once() {
        let place = tempfile::tempdir().unwrap();
        let (tree, outside) = (place.path().join("tree"), place.path().join("outside"));
        fs::create_dir_all(tree.join("a/b/empty")).unwrap();
        fs::create_dir_all(tree.join("c")).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("stays"), vec![1; 10_000]).unwrap();
        fs::write(tree.join("a/one"), vec![1; 10_000]).unwrap();
        fs::write(tree.join("a/b/two"), "2").unwrap();
        fs::hard_link(tree.join("a/one"), tree.join("c/one")).unwrap();
        symlink(&outside, tree.join("c/out")).unwrap();
        std::os::unix::net::UnixListener::bind(tree.join("c/socket")).unwrap();

        // Each once: the folders, the two files, the link and the socket.
        let counted = [
            "",
            "a",
            "a/b",
            "a/b/empty",
            "c",
            "a/one",
            "a/b/two",
            "c/out",
            "c/socket",
        ];
        let takes = |name: &&str| fs::symlink_metadata(tree.join(name)).unwrap().blocks() * 512;
        let expected = Amount {
            files: counted.len() as u64,
            bytes: counted.iter().map(takes).sum(),
        };
        assert_eq!(measure(&tree, &|| false).unwrap(), expected);
        assert!(measure(&tree, &|| true).is_err());
        let calls = std::cell::Cell::new(0);
        let later = || {
            calls.set(calls.get() + 1);
            calls.get() == 5
        };
        assert!(measure(&tree, &later).is_err());
        assert_eq!(calls.get(), 5);

        crate::remove::remove_all(&tree).unwrap();
        assert!(!tree.exists());
        assert_eq!(fs::read(outside.join("stays")).unwrap().len(), 10_000);
    }

    #[test]
    fn a_folder_that_moves_while_it_is_measured_is_passed_over() {
        // Early, halfway down, and on the way back.
        for when in [2, 100, 160, 250] {
            let place = tempfile::tempdir().unwrap();
            let top = place.path().join("top");
            fs::create_dir(&top).unwrap();
            chain(&top, 100);
            let calls = std::cell::Cell::new(0);
            let moving = || {
                calls.set(calls.get() + 1);
                if calls.get() == when {
                    fs::rename(top.join("d/d/d"), place.path().join("away")).unwrap();
                }
                false
            };
            assert!(measure(&top, &moving).unwrap().files <= 301);
        }
    }
}
