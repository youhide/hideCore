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

/// How deep [`read`] goes: it goes by recursion. What is deeper is copied all the same, and only
/// not warmed.
const DEEPEST: usize = 500;

/// So many levels of a copy stay open, more than ordinary trees have. Deeper, only the folder that
/// is at work is, however many there are.
const OPEN: usize = 128;

/// The kernel's longest path, with the zero at its end.
const PATH_MAX: usize = 4096;

/// How much the walk through a machine's or a volume's folders may hold in memory: the names of
/// the folders that wait, and a little for each level. Folders without end would take all.
pub const MOST_NAMES: usize = 256 << 20;

/// What is left of what a walk may hold, for all its levels together.
struct Room(usize);

impl Room {
    fn take(&mut self, bytes: usize) -> io::Result<()> {
        let left = self.0.checked_sub(bytes);
        self.0 = left.ok_or_else(|| io::Error::other("too many folders"))?;
        Ok(())
    }

    fn give(&mut self, bytes: usize) {
        self.0 += bytes;
    }
}

/// The names of the folders that wait in one folder: one buffer, with a zero behind each.
#[derive(Default)]
struct Names {
    all: Vec<u8>,
    taken: usize,
}

impl Names {
    fn add(&mut self, name: &CStr, room: &mut Room) -> io::Result<()> {
        room.take(name.to_bytes_with_nul().len())?;
        self.all.extend(name.to_bytes_with_nul());
        Ok(())
    }

    fn next(&mut self) -> Option<CString> {
        let name = CStr::from_bytes_until_nul(&self.all[self.taken..]).ok()?;
        self.taken += name.to_bytes_with_nul().len();
        Some(name.to_owned())
    }
}

/// Between two looks whether to stop, in a large file.
const PIECE: u64 = 16 << 20;

/// What the whole of a copy needs.
struct Copying<'a> {
    top: OwnedFd,
    /// Where it is, from the top, for an error to say.
    path: Vec<u8>,
    /// What was copied under more than one name, by what it is in the source:
    /// its first copy, by its folder in `kept` and its name. Not the folder
    /// itself, open: there are thousands of these.
    links: HashMap<(u64, u64), (usize, CString)>,
    /// The folders that lead to those, each by the one above and its name; the first is the top.
    /// A whole path for each would be too much where folders are nested deeply.
    kept: Vec<(usize, CString)>,
    room: Room,
    how: &'a How<'a>,
}

/// A folder that is being copied.
struct Folder {
    /// In the folder above.
    name: CString,
    /// Closed far down, while a deeper one is at work.
    open: Option<Pair>,
    /// Which folders these are, to know them again: the source and the copy.
    ids: [(u64, u64); 2],
    /// Of the source, before it was read.
    stat: Stat,
    /// The folders in it that are still to be copied.
    waiting: Names,
    /// How long `Copying::path` is up to here.
    path: usize,
    /// Its place in `Copying::kept`, if it has one.
    kept: Option<usize>,
}

/// A folder and its copy.
struct Pair {
    from: OwnedFd,
    to: OwnedFd,
}

impl Pair {
    fn ids(&self) -> io::Result<[(u64, u64); 2]> {
        let of = |folder| rustix::fs::fstat(folder).map(|stat| id(&stat));
        Ok([of(&self.from)?, of(&self.to)?])
    }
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
    /// [`MOST_NAMES`], if not for a test.
    pub most_names: usize,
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
        most_names: MOST_NAMES,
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
        links: HashMap::new(),
        kept: vec![(0, CString::default())],
        room: Room(how.most_names),
        how,
    };
    if let Err(error) = contents(Pair { from, to }, &mut copying) {
        let file = String::from_utf8_lossy(&copying.path);
        return Err(if (how.stop)() || file.is_empty() {
            error
        } else {
            io::Error::new(error.kind(), format!("copying {file}: {error}"))
        });
    }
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
    measure_within(folder, MOST_NAMES, stop)
}

/// [`measure`], which holds `most_names` bytes at most.
fn measure_within(folder: &Path, most_names: usize, stop: &dyn Fn() -> bool) -> io::Result<Amount> {
    let mut all = Amount::default();
    let folder = open(folder, FOLDER, Mode::empty())?;
    let (mut links, mut room) = (HashSet::new(), Room(most_names));
    measure_in(&folder, &mut links, &mut all, &mut room, stop)?;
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
    waiting: Names,
}

impl Level {
    /// What was taken of the [`Room`] for it and the folders that wait in it.
    fn held(&self) -> usize {
        size_of::<Self>() + self.name.count_bytes() + self.waiting.all.len()
    }
}

/// Without recursion, and with only the deepest folder open besides the top: folders may be
/// nested without end by programs that are not trusted.
fn measure_in(
    top: &OwnedFd,
    links: &mut HashSet<(u64, u64)>,
    all: &mut Amount,
    room: &mut Room,
    stop: &dyn Fn() -> bool,
) -> io::Result<()> {
    let mut levels = vec![Level {
        name: CString::default(),
        id: id(&rustix::fs::fstat(top)?),
        waiting: measure_files(top, links, all, room, stop)?,
    }];
    // The deepest level's folder, if that is not the top.
    let mut open: Option<OwnedFd> = None;
    while let Some(level) = levels.last_mut() {
        let Some(name) = level.waiting.next() else {
            // The top is the last, after which nothing is taken.
            if let Some(level) = levels.pop()
                && !levels.is_empty()
            {
                room.give(level.held());
            }
            open = back(top, open, &mut levels, room, stop)?;
            continue;
        };
        // One that is empty has nothing in it to ask at.
        if stop() {
            return Err(io::Error::other("stopped"));
        }
        let above = open.as_ref().unwrap_or(top);
        let folder = match openat(above, &name, FOLDER, Mode::empty()) {
            Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => continue,
            folder => folder?,
        };
        let stat = rustix::fs::fstat(&folder)?;
        *all += Amount::of(&stat);
        room.take(size_of::<Level>() + name.count_bytes())?;
        levels.push(Level {
            name,
            id: id(&stat),
            waiting: measure_files(&folder, links, all, room, stop)?,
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
    room: &mut Room,
    stop: &dyn Fn() -> bool,
) -> io::Result<Names> {
    let mut folders = Names::default();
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
            folders.add(name, room)?;
        } else if stat.st_nlink == 1 || links.insert(id(&stat)) {
            // Not another name of what was counted.
            *all += Amount::of(&stat);
        }
    }
    folders.all.shrink_to_fit();
    Ok(folders)
}

/// Opens the folder of the last level, coming from `gone`, a folder in it. `None` is the top.
/// Levels that are not where they were any more are dropped.
fn back(
    top: &OwnedFd,
    gone: Option<OwnedFd>,
    levels: &mut Vec<Level>,
    room: &mut Room,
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
                for dropped in levels.drain(depth..) {
                    room.give(dropped.held());
                }
                break;
            }
        }
    }
    Ok(open)
}

fn id(stat: &Stat) -> (u64, u64) {
    (stat.st_dev, stat.st_ino)
}

/// Copies what is in the top and then dresses it, without recursion. A folder's files come
/// first, then its folders, and it is dressed when it is left: what goes into it changes its time.
fn contents(top: Pair, copying: &mut Copying<'_>) -> io::Result<()> {
    let mut folders = vec![Folder {
        name: CString::default(),
        ids: top.ids()?,
        stat: rustix::fs::fstat(&top.from)?,
        open: Some(top),
        waiting: Names::default(),
        path: 0,
        kept: Some(0),
    }];
    files(&mut folders, copying)?;
    while let Some(folder) = folders.last_mut() {
        if let Some(name) = folder.waiting.next() {
            if (copying.how.stop)() {
                return Err(io::Error::other("stopped"));
            }
            enter(&mut folders, name, copying)?;
            continue;
        }
        let folder = folders.pop().expect("there is one");
        copying.path.truncate(folder.path);
        let held = size_of::<Folder>() + folder.name.count_bytes() + folder.waiting.all.len();
        copying.room.give(held);
        let pair = folder.open.expect("the one at work is open");
        // Of the top, as it is now.
        let stat = if folders.is_empty() {
            rustix::fs::fstat(&pair.from)?
        } else {
            folder.stat
        };
        dress(&pair.from, &pair.to, &stat, copying.how.whose)?;
        (copying.how.count)(Amount::of(&stat));
        let Some(above) = folders.last() else {
            break;
        };
        if above.open.is_none() {
            let from = again(&folders, &pair.from, Side::From, copying)?;
            let to = again(&folders, &pair.to, Side::To, copying)?;
            folders.last_mut().expect("there is one").open = Some(Pair { from, to });
        }
    }
    Ok(())
}

/// Has `copying.path` name `name` in the folder that it is at.
fn go_to(path: &mut Vec<u8>, above: usize, name: &CStr) {
    path.truncate(above);
    if above > 0 {
        path.push(b'/');
    }
    path.extend(name.to_bytes());
}

/// Copies what is in the last folder and is no folder, and notes those that are.
fn files(folders: &mut [Folder], copying: &mut Copying<'_>) -> io::Result<()> {
    let folder = folders.last().expect("there is one");
    let pair = folder.open.as_ref().expect("the one at work is open");
    let (path, mut waiting) = (folder.path, Names::default());
    // It has a descriptor of its own, and borrows nothing.
    let entries = Dir::read_from(&pair.from)?;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if name == c"." || name == c".." {
            continue;
        }
        if (copying.how.stop)() {
            return Err(io::Error::other("stopped"));
        }
        // It stays if this fails, to say which file it was.
        go_to(&mut copying.path, path, name);
        let pair = folders.last().expect("there is one").open.as_ref();
        let from = &pair.expect("the one at work is open").from;
        let stat = statat(from, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
            waiting.add(name, &mut copying.room)?;
        } else {
            one(folders, name, &stat, copying)?;
        }
    }
    copying.path.truncate(path);
    waiting.all.shrink_to_fit();
    folders.last_mut().expect("there is one").waiting = waiting;
    Ok(())
}

/// Goes into the folder `name` of the last one: makes its copy, and copies its files.
fn enter(folders: &mut Vec<Folder>, name: CString, copying: &mut Copying<'_>) -> io::Result<()> {
    let depth = folders.len() - 1;
    let above = folders.last_mut().expect("there is one");
    let pair = above.open.as_ref().expect("the one at work is open");
    go_to(&mut copying.path, above.path, &name);
    let stat = statat(&pair.from, &name, AtFlags::SYMLINK_NOFOLLOW)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        // It is something else by now.
        return one(folders, &name, &stat, copying);
    }
    let from = openat(&pair.from, &name, FOLDER, Mode::empty())?;
    mkdirat(&pair.to, &name, Mode::from_raw_mode(0o700))?;
    let to = openat(&pair.to, &name, FOLDER, Mode::empty())?;
    // The top is not counted: there is one.
    copying
        .room
        .take(size_of::<Folder>() + name.count_bytes())?;
    // What is made in it later is as in the original. No disk but Btrfs knows of it.
    let _ = overwritten_as(&from, &to);
    let pair = Pair { from, to };
    if depth >= OPEN {
        above.open = None;
    }
    folders.push(Folder {
        name,
        ids: pair.ids()?,
        stat,
        open: Some(pair),
        waiting: Names::default(),
        path: copying.path.len(),
        kept: None,
    });
    files(folders, copying)
}

#[derive(Clone, Copy)]
enum Side {
    From = 0,
    To = 1,
}

/// Opens the last folder again, which was closed, coming from `gone`, one that was in it.
fn again(
    folders: &[Folder],
    gone: &OwnedFd,
    side: Side,
    copying: &mut Copying<'_>,
) -> io::Result<OwnedFd> {
    let is = |folder: &OwnedFd, wanted: &Folder| -> io::Result<bool> {
        Ok(id(&rustix::fs::fstat(folder)?) == wanted.ids[side as usize])
    };
    let wanted = folders.last().expect("there is one");
    // No path, which might be too long. It may lead elsewhere if a folder was moved.
    if let Ok(above) = openat(gone, c"..", FOLDER, Mode::empty())
        && is(&above, wanted)?
    {
        return Ok(above);
    }
    // By the names then, from the last that stayed open.
    let pair = folders[OPEN - 1].open.as_ref().expect("it stays open");
    let last = [&pair.from, &pair.to][side as usize];
    let mut open: Option<OwnedFd> = None;
    for folder in &folders[OPEN..] {
        if (copying.how.stop)() {
            return Err(io::Error::other("stopped"));
        }
        let above = open.as_ref().unwrap_or(last);
        let next = match openat(above, &folder.name, FOLDER, Mode::empty()) {
            Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => None,
            next => Some(next?),
        };
        match next {
            Some(next) if is(&next, folder)? => open = Some(next),
            _ => {
                copying.path.truncate(folder.path);
                return Err(io::Error::other("the folder is not where it was any more"));
            }
        }
    }
    Ok(open.expect("there are folders below those that stay open"))
}

/// Has the last folder, and with it those above, a place in `kept`.
fn keep(
    folders: &mut [Folder],
    kept: &mut Vec<(usize, CString)>,
    room: &mut Room,
) -> io::Result<usize> {
    let known = folders.iter().rposition(|folder| folder.kept.is_some());
    let known = known.expect("the top has one");
    let mut place = folders[known].kept.expect("just found");
    for folder in &mut folders[known + 1..] {
        room.take(size_of::<(usize, CString)>() + folder.name.count_bytes())?;
        kept.push((place, folder.name.clone()));
        place = kept.len() - 1;
        folder.kept = Some(place);
    }
    Ok(place)
}

/// `linkat` from the top to what was copied first, whose path may be longer than the kernel takes:
/// then it goes down in pieces.
fn link(
    copying: &Copying<'_>,
    first: &(usize, CString),
    to: &OwnedFd,
    name: &CStr,
) -> io::Result<()> {
    let (mut place, mut names) = (first.0, vec![first.1.as_c_str()]);
    while place != 0 {
        let (above, name) = &copying.kept[place];
        names.push(name);
        place = *above;
    }
    let mut folder: Option<OwnedFd> = None;
    let mut path = Vec::new();
    while let Some(next) = names.pop() {
        if !path.is_empty() && path.len() + 1 + next.count_bytes() >= PATH_MAX {
            let above = folder.as_ref().unwrap_or(&copying.top);
            let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            folder = Some(openat(above, &path, flags, Mode::empty())?);
            path.clear();
        }
        if !path.is_empty() {
            path.push(b'/');
        }
        path.extend(next.to_bytes());
    }
    let above = folder.as_ref().unwrap_or(&copying.top);
    Ok(linkat(above, &path, to, name, AtFlags::empty())?)
}

/// Copies what is no folder.
fn one(
    folders: &mut [Folder],
    name: &CStr,
    stat: &Stat,
    copying: &mut Copying<'_>,
) -> io::Result<()> {
    let kind = FileType::from_raw_mode(stat.st_mode);
    if stat.st_nlink > 1 {
        let same = (stat.st_dev, stat.st_ino);
        if let Some(first) = copying.links.get(&same) {
            let pair = folders.last().expect("there is one").open.as_ref();
            return link(
                copying,
                first,
                &pair.expect("the one at work is open").to,
                name,
            );
        }
        let place = keep(folders, &mut copying.kept, &mut copying.room)?;
        copying
            .links
            .insert((stat.st_dev, stat.st_ino), (place, name.to_owned()));
    }
    let pair = folders.last().expect("there is one").open.as_ref();
    let Pair { from, to } = pair.expect("the one at work is open");
    let new = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let old = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let hidden = Mode::from_raw_mode(0o600);
    match kind {
        FileType::RegularFile => {
            let source = openat(from, name, old, Mode::empty())?;
            let copy = openat(to, name, new, hidden)?;
            let (source, copy) = content(source, copy, stat, copying)?;
            dress(&source, &copy, stat, copying.how.whose)
        }
        FileType::Symlink => {
            let target = readlinkat(from, name, Vec::new())?;
            symlinkat(&target, to, name)?;
            (copying.how.count)(Amount::of(stat));
            own(to, name, stat, copying.how.whose)
        }
        // A character device without a number is none: with it overlayfs, so also the Docker in a
        // machine, says that a file below is gone.
        FileType::Fifo | FileType::Socket | FileType::CharacterDevice if stat.st_rdev == 0 => {
            mknodat(to, name, kind, Mode::from_raw_mode(stat.st_mode), 0)?;
            (copying.how.count)(Amount::of(stat));
            own(to, name, stat, copying.how.whose)?;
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
            (copying.how.count)(Amount::of(stat));
            own(to, name, stat, copying.how.whose)?;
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
    use std::sync::{Mutex, MutexGuard, PoisonError};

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

        read(&from, &|| false).unwrap();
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
            most_names: MOST_NAMES,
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
                most_names: MOST_NAMES,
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

    /// A folder for what is too deep for `TempDir` to delete: a test that failed would run out of
    /// stack there, and not say why. One test at a time has one: a folder that is too deep does not
    /// tell whose it is.
    struct Place(
        tempfile::TempDir,
        #[expect(dead_code)] MutexGuard<'static, ()>,
    );

    static DEEP: Mutex<()> = Mutex::new(());

    impl Place {
        fn new() -> Self {
            // One that failed before says so itself.
            let alone = DEEP.lock().unwrap_or_else(PoisonError::into_inner);
            Self(tempfile::tempdir().unwrap(), alone)
        }

        fn path(&self) -> &Path {
            self.0.path()
        }

        /// How many files are open in it. Other tests have some open too.
        fn open(&self) -> usize {
            let open = fs::read_dir("/proc/self/fd").unwrap().flatten();
            let ours = open.filter(|open| match fs::read_link(open.path()) {
                Ok(path) => path.starts_with(self.path()),
                // Too deep for a path, and so of this test.
                Err(error) => error.raw_os_error() == Some(libc::ENAMETOOLONG),
            });
            ours.count()
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            for entry in fs::read_dir(self.path()).unwrap().flatten() {
                let _ = crate::remove::remove_all(&entry.path());
            }
        }
    }

    #[test]
    fn very_deep_folders_are_measured_and_removed() {
        const DEPTH: usize = 20_000;
        let place = Place::new();
        let top = place.path().join("top");
        fs::create_dir(&top).unwrap();
        chain(&top, DEPTH);
        on_a_small_stack(|| {
            let (calls, most) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
            let watch = || {
                calls.set(calls.get() + 1);
                if calls.get() % 1000 == 0 {
                    most.set(most.get().max(place.open()));
                }
                false
            };
            // The top, and at each level a file and two folders.
            let all = measure(&top, &watch).unwrap();
            assert_eq!(all.files, 3 * DEPTH as u64 + 1);
            // Once for each in the list, and once more for each folder.
            assert_eq!(calls.get(), 5 * DEPTH);
            assert!(most.get() < 10, "{} open", most.get());
            crate::remove::remove_all(&top).unwrap();
        });
        assert!(!top.exists());
    }

    /// The folder `depth` levels down a [`chain`].
    fn down(top: &Path, depth: usize) -> OwnedFd {
        let mut folder = open(top, FOLDER, Mode::empty()).unwrap();
        for _ in 0..depth {
            folder = openat(&folder, "d", FOLDER, Mode::empty()).unwrap();
        }
        folder
    }

    #[test]
    fn folders_however_deep_are_copied() {
        const DEPTH: usize = 30_000;
        /// Around where folders are closed, where a path gets too long, and at the end.
        const DATED: [usize; 7] = [1, OPEN - 1, OPEN, OPEN + 1, 2048, DEPTH - 1, DEPTH];
        let place = Place::new();
        let (from, to) = (place.path().join("from"), place.path().join("to"));
        fs::create_dir(&from).unwrap();
        chain(&from, DEPTH);
        let (near, far) = (down(&from, DEPTH / 2), down(&from, DEPTH));
        let new = OFlags::WRONLY | OFlags::CREATE | OFlags::CLOEXEC;
        let file = openat(&near, "linked", new, Mode::from_raw_mode(0o600)).unwrap();
        rustix::io::write(&file, b"once").unwrap();
        linkat(&near, "linked", &far, "too", AtFlags::empty()).unwrap();
        linkat(&near, "linked", from_folder(&from), "and", AtFlags::empty()).unwrap();
        let old = |depth: usize| {
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::new(1000 + depth as u64, 5)
        };
        for depth in DATED {
            File::from(down(&from, depth))
                .set_modified(old(depth))
                .unwrap();
        }
        on_a_small_stack(|| {
            let (calls, most) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
            let watch = || {
                calls.set(calls.get() + 1);
                if calls.get() % 1000 == 0 {
                    most.set(most.get().max(place.open()));
                }
                false
            };
            tree(folder(&from).unwrap().as_fd(), &to, &|id| id, &watch).unwrap();
            // Two for each level that stays open, and those at work.
            assert!(
                (2 * OPEN..2 * OPEN + 10).contains(&most.get()),
                "{} open",
                most.get()
            );
        });
        let all = |folder| measure(folder, &|| false).unwrap();
        assert_eq!(all(&to).files, all(&from).files);
        for depth in DATED {
            let copy = File::from(down(&to, depth));
            assert_eq!(
                copy.metadata().unwrap().modified().unwrap(),
                old(depth),
                "{depth}"
            );
        }
        let ino = |folder: &OwnedFd, name| statat(folder, name, AtFlags::empty()).unwrap().st_ino;
        let first = ino(&from_folder(&to), "and");
        assert_eq!(ino(&down(&to, DEPTH / 2), "linked"), first);
        assert_eq!(ino(&down(&to, DEPTH), "too"), first);
        crate::remove::remove_all(&from).unwrap();
        crate::remove::remove_all(&to).unwrap();
    }

    fn from_folder(path: &Path) -> OwnedFd {
        open(path, FOLDER, Mode::empty()).unwrap()
    }

    #[test]
    fn a_folder_far_down_that_moves_is_found_again_or_named() {
        for gone in [false, true] {
            let place = tempfile::tempdir().unwrap();
            let (from, to) = (place.path().join("from"), place.path().join("to"));
            fs::create_dir(&from).unwrap();
            chain(&from, 300);
            let at = |depth| from.join(vec!["d"; depth].join("/"));
            let calls = std::cell::Cell::new(0);
            let moving = || {
                calls.set(calls.get() + 1);
                // Four or five in each folder on the way down: below what is moved.
                if calls.get() == 1100 {
                    fs::rename(at(200), place.path().join("away")).unwrap();
                    if gone {
                        fs::rename(at(150), place.path().join("also")).unwrap();
                    }
                }
                false
            };
            let copied = tree(folder(&from).unwrap().as_fd(), &to, &|id| id, &moving);
            if gone {
                let why = copied.unwrap_err().to_string();
                let named = format!("copying {}: ", vec!["d"; 150].join("/"));
                assert!(why.starts_with(&named), "{why}");
                assert!(why.ends_with("not where it was any more"), "{why}");
            } else {
                copied.unwrap();
                let all = measure(&to, &|| false).unwrap();
                assert_eq!(all.files, 3 * 300 + 1);
            }
        }
    }

    #[test]
    fn names_that_would_take_too_much_memory_give_up() {
        let place = tempfile::tempdir().unwrap();
        let from = place.path().join("from");
        // Many beside each other, and then many inside each other.
        for wide in [true, false] {
            fs::create_dir(&from).unwrap();
            if wide {
                for number in 0..200 {
                    fs::create_dir(from.join(number.to_string())).unwrap();
                }
            } else {
                chain(&from, 200);
            }
            let why = measure_within(&from, 500, &|| false).unwrap_err();
            assert_eq!(why.to_string(), "too many folders");
            assert!(measure_within(&from, 1 << 20, &|| false).is_ok());
            let copy = |to: &str, most_names| {
                let how = How {
                    whose: &|id| id,
                    stop: &|| false,
                    count: &|_| (),
                    devices: Devices::LeftOut,
                    most_names,
                };
                let source = folder(&from).unwrap();
                counted(source.as_fd(), &place.path().join(to), &how)
            };
            let why = copy("no", 500).unwrap_err().to_string();
            assert!(why.ends_with("too many folders"), "{why}");
            copy("yes", 1 << 20).unwrap();
            for folder in ["from", "no", "yes"] {
                crate::remove::remove_all(&place.path().join(folder)).unwrap();
            }
        }
    }

    #[test]
    fn what_is_left_is_given_back() {
        let place = tempfile::tempdir().unwrap();
        // Each of these fits, one after the other, and not all at once.
        for number in 0..50 {
            fs::create_dir_all(place.path().join(format!("{number}/a/b/c"))).unwrap();
        }
        let most = 50 * 4 + 4 * size_of::<Folder>();
        assert!(measure_within(place.path(), most, &|| false).is_ok());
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
    fn many_empty_folders_can_be_stopped_too() {
        let place = tempfile::tempdir().unwrap();
        let (from, to) = (place.path().join("from"), place.path().join("to"));
        for number in 0..50 {
            fs::create_dir_all(from.join(number.to_string())).unwrap();
        }
        let calls = std::cell::Cell::new(0);
        let later = || {
            calls.set(calls.get() + 1);
            calls.get() >= 60
        };
        assert!(measure(&from, &later).is_err());
        assert_eq!(calls.replace(0), 60);
        assert!(tree(folder(&from).unwrap().as_fd(), &to, &|id| id, &later).is_err());
        // All were in the list, and nine were made.
        assert_eq!(fs::read_dir(&to).unwrap().count(), 9);
    }

    #[test]
    fn a_folder_that_moves_while_it_is_measured_is_passed_over() {
        // Early, halfway down, and on the way back.
        for when in [2, 150, 250, 480] {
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
