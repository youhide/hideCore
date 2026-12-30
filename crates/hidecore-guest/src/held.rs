//! The room that files take which are in no folder any more: deleted, and still open or mapped
//! by a program that is not trusted (ADR 0045).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rustix::fs::{CWD, Mode, OFlags, makedev, openat, statfs};

use crate::sys;

/// So many descriptors and mappings are looked at. An ordinary build, with hundreds of programs
/// at once, has some hundred thousand; more would hold the look up for long.
pub const MOST_OPEN: usize = 2_000_000;

/// So many tables of descriptors of one process are told apart. What has more is looked at again.
const TABLES: usize = 8;

/// What was found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Held {
    /// What the files take on the disk.
    files: u64,
    /// How long the mappings are of files whose own size the kernel does not tell us. It may be
    /// more than they take: they can have holes.
    mapped: u64,
}

impl Held {
    /// The room they take, if the disk has lost `lost` bytes in all.
    pub fn bytes(&self, lost: u64) -> u64 {
        self.files + self.mapped.min(lost)
    }
}

/// The room of the deleted files that `processes` hold, of the disk that `folder` is on. A build
/// sees its files through overlays, which have devices of their own. `None` if there is more to
/// look at than `most`. What was found so far is returned once `stop` says so.
pub fn held(
    processes: &[u32],
    folder: &Path,
    most: usize,
    stop: &dyn Fn() -> bool,
) -> io::Result<Option<Held>> {
    look(processes, folder, most, stop, true)
}

/// `follow` says whether to try the links to mapped files, which only real root may.
fn look(
    processes: &[u32],
    folder: &Path,
    most: usize,
    stop: &dyn Fn() -> bool,
    follow: bool,
) -> io::Result<Option<Held>> {
    let mut looking = Looking {
        device: fs::metadata(folder)?.dev(),
        mounted: mounted(folder)?,
        files: HashSet::new(),
        inodes: HashSet::new(),
        mapped: HashMap::new(),
        held: 0,
        left: most,
        stop,
    };
    for &process in processes {
        // What vanishes meanwhile is passed over.
        let Ok(threads) = fs::read_dir(format!("/proc/{process}/task")) else {
            continue;
        };
        let threads: Vec<u32> = threads
            .flatten()
            .filter_map(|thread| thread.file_name().to_str()?.parse().ok())
            .collect();
        let go_on = looking.open(process, &threads) && looking.maps(&threads, follow);
        if !go_on {
            if looking.left == 0 {
                return Ok(None);
            }
            break;
        }
    }
    // Not what is open as well.
    let mapped = looking.mapped.iter();
    let mapped = mapped.filter(|((_, inode), _)| !looking.inodes.contains(inode));
    Ok(Some(Held {
        files: looking.held,
        mapped: mapped.map(|(_, length)| length).sum(),
    }))
}

struct Looking<'a> {
    /// The disk, as `stat` names it.
    device: u64,
    /// The disk as `maps` names it, which is another on a Btrfs.
    mounted: Option<u64>,
    /// Counted, by device and inode.
    files: HashSet<(u64, u64)>,
    inodes: HashSet<u64>,
    /// Lengths of mappings of files that could not be looked at.
    mapped: HashMap<(u64, u64), u64>,
    held: u64,
    left: usize,
    stop: &'a dyn Fn() -> bool,
}

impl Looking<'_> {
    /// Whether to go on.
    fn one_more(&mut self) -> bool {
        self.left = self.left.saturating_sub(1);
        self.left > 0 && !(self.stop)()
    }

    /// Counts what `path` leads to, if it is a deleted file of the disk.
    fn file(&mut self, path: &str) -> io::Result<()> {
        // Of what the link leads to.
        let file = fs::metadata(path)?;
        let overlay = || statfs(path).is_ok_and(|stat| stat.f_type == libc::OVERLAYFS_SUPER_MAGIC);
        if file.is_file()
            && file.nlink() == 0
            && (file.dev() == self.device || overlay())
            && self.files.insert((file.dev(), file.ino()))
        {
            self.inodes.insert(file.ino());
            self.held += file.blocks() * 512;
        }
        Ok(())
    }

    /// The descriptors of a process, also of threads that have a table of their own.
    fn open(&mut self, process: u32, threads: &[u32]) -> bool {
        let mut seen: Vec<u32> = Vec::new();
        for &thread in threads {
            // Where the kernel cannot compare, all are looked at.
            let shares = |other: &u32| sys::same_files(*other, thread).unwrap_or(false);
            if seen.iter().any(shares) {
                continue;
            }
            let Ok(open) = fs::read_dir(format!("/proc/{process}/task/{thread}/fd")) else {
                continue;
            };
            if seen.len() < TABLES {
                seen.push(thread);
            }
            for entry in open.flatten() {
                if !self.one_more() {
                    return false;
                }
                let _ = self.file(&entry.path().to_string_lossy());
            }
        }
        true
    }

    /// The memory that a process has of deleted files.
    fn maps(&mut self, threads: &[u32], follow: bool) -> bool {
        // Threads share it. The first may have ended, and says nothing then.
        for &thread in threads {
            let Ok(maps) = fs::File::open(format!("/proc/{thread}/maps")) else {
                continue;
            };
            let mut maps = BufReader::new(maps);
            let (mut line, mut any, mut overlays) = (Vec::new(), false, None);
            while let Ok(1..) = maps.read_until(b'\n', &mut line) {
                any = true;
                if !self.one_more() {
                    return false;
                }
                if let Some(mapping) = Mapping::deleted(&line) {
                    let path = format!(
                        "/proc/{thread}/map_files/{:x}-{:x}",
                        mapping.start, mapping.end
                    );
                    let looked = match follow {
                        true => self.file(&path),
                        false => Err(io::ErrorKind::PermissionDenied.into()),
                    };
                    if looked.is_err_and(|error| error.kind() == io::ErrorKind::PermissionDenied) {
                        let overlays = overlays.get_or_insert_with(|| overlays_of(thread));
                        if Some(mapping.device) == self.mounted
                            || overlays.contains(&mapping.device)
                        {
                            let file = (mapping.device, mapping.inode);
                            *self.mapped.entry(file).or_default() += mapping.end - mapping.start;
                        }
                    }
                }
                line.clear();
            }
            if any {
                break;
            }
        }
        true
    }
}

/// A line of `maps` for a file that was deleted.
struct Mapping {
    start: u64,
    end: u64,
    device: u64,
    inode: u64,
}

impl Mapping {
    fn deleted(line: &[u8]) -> Option<Self> {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        if !line.ends_with(b" (deleted)") {
            return None;
        }
        // Addresses, rights, offset, device, inode, and the path, which may be any bytes.
        let mut words = line.split(|byte| *byte == b' ');
        let mut word = || str::from_utf8(words.next()?).ok();
        let (start, end) = word()?.split_once('-')?;
        let (_, _) = (word()?, word()?);
        let (major, minor) = word()?.split_once(':')?;
        let number = |text| u64::from_str_radix(text, 16).ok();
        let part = |text| u32::from_str_radix(text, 16).ok();
        Some(Self {
            start: number(start)?,
            end: number(end)?,
            device: makedev(part(major)?, part(minor)?),
            inode: word()?.parse().ok()?,
        })
    }
}

/// The device in a line of `mountinfo`, its third word.
fn device_of(line: &str) -> Option<u64> {
    let (major, minor) = line.split(' ').nth(2)?.split_once(':')?;
    Some(makedev(major.parse().ok()?, minor.parse().ok()?))
}

/// The device of the file system that `folder` is on, as mounts and `maps` name it.
fn mounted(folder: &Path) -> io::Result<Option<u64>> {
    let open = openat(CWD, folder, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())?;
    let about = format!(
        "/proc/self/fdinfo/{}",
        std::os::fd::AsRawFd::as_raw_fd(&open)
    );
    let about = fs::read_to_string(about)?;
    let mount = about.lines().find_map(|line| line.strip_prefix("mnt_id:"));
    let Some(mount) = mount.map(str::trim) else {
        return Ok(None);
    };
    let mounts = fs::read_to_string("/proc/self/mountinfo")?;
    let line = mounts
        .lines()
        .find(|line| line.split(' ').next() == Some(mount));
    Ok(line.and_then(device_of))
}

/// The devices of the overlays that a process sees.
fn overlays_of(process: u32) -> Vec<u64> {
    let mounts = fs::read_to_string(format!("/proc/{process}/mountinfo")).unwrap_or_default();
    let overlays = mounts.lines().filter(|line| line.contains(" - overlay "));
    overlays.filter_map(device_of).collect()
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::process::{Child, Command};
    use std::sync::Mutex;

    use super::*;

    /// Those that hold deleted files in this process take turns.
    static OURS: Mutex<()> = Mutex::new(());

    fn ours() -> std::sync::MutexGuard<'static, ()> {
        OURS.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    const ON: &dyn Fn() -> bool = &|| false;
    const BIG: u64 = 1 << 20;

    fn of(process: u32, folder: &Path) -> u64 {
        held(&[process], folder, MOST_OPEN, ON)
            .unwrap()
            .unwrap()
            .bytes(u64::MAX)
    }

    /// A file of a megabyte, open, and deleted.
    fn gone(folder: &Path, name: &str) -> fs::File {
        let path = folder.join(name);
        let mut file = fs::File::create(&path).unwrap();
        file.write_all(&vec![1; BIG as usize]).unwrap();
        file.sync_all().unwrap();
        fs::remove_file(path).unwrap();
        file
    }

    #[test]
    fn deleted_files_that_are_open_take_room() {
        let _ours = ours();
        let folder = tempfile::tempdir().unwrap();
        let own = std::process::id();
        fs::write(folder.path().join("stays"), vec![1; BIG as usize]).unwrap();
        let stays = fs::File::open(folder.path().join("stays")).unwrap();
        assert!(of(own, folder.path()) < BIG, "it is in a folder");
        let file = gone(folder.path(), "gone");
        let again = fs::File::open(format!("/proc/self/fd/{}", file.as_raw_fd())).unwrap();
        let size = of(own, folder.path());
        assert!((BIG..2 * BIG).contains(&size), "once: {size}");
        drop((file, again, stays));
        assert!(of(own, folder.path()) < BIG);
    }

    #[test]
    fn a_thread_with_descriptors_of_its_own_hides_nothing() {
        let _ours = ours();
        let folder = tempfile::tempdir().unwrap();
        let (says, said) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            // In here, so that a failure drops it, and the thread ends.
            let (ends, end) = std::sync::mpsc::channel::<()>();
            let folder = folder.path();
            scope.spawn(move || {
                sys::own_files();
                let _file = gone(folder, "gone");
                says.send(rustix::thread::gettid()).unwrap();
                let _ = end.recv();
            });
            let thread = said.recv().unwrap().as_raw_nonzero().get() as u32;
            let own = std::process::id();
            assert!(!sys::same_files(own, thread).unwrap());
            let size = of(own, folder);
            assert!((BIG..2 * BIG).contains(&size), "{size}");
            drop(ends);
        });
        let shares = std::thread::spawn(|| {
            let own = std::process::id();
            let thread = rustix::thread::gettid().as_raw_nonzero().get() as u32;
            assert!(sys::same_files(own, thread).unwrap());
        });
        shares.join().unwrap();
    }

    /// A program that runs from a file that is a megabyte longer than what it maps.
    fn runs_deleted(folder: &Path) -> Child {
        let path = folder.join("sleep");
        fs::copy("/bin/sleep", &path).unwrap();
        let mut file = fs::File::options().append(true).open(&path).unwrap();
        file.write_all(&vec![1; BIG as usize]).unwrap();
        file.sync_all().unwrap();
        drop(file);
        let child = loop {
            // Another test's child may still have the file open to write.
            match Command::new(&path).arg("60").spawn() {
                Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy => {}
                child => break child.unwrap(),
            }
        };
        fs::remove_file(path).unwrap();
        child
    }

    #[test]
    fn deleted_files_that_are_only_mapped_take_room() {
        let folder = tempfile::tempdir().unwrap();
        let mut child = runs_deleted(folder.path());
        let measured = look(&[child.id()], folder.path(), MOST_OPEN, ON, true);
        let mapped = look(&[child.id()], folder.path(), MOST_OPEN, ON, false);
        child.kill().unwrap();
        child.wait().unwrap();
        let (measured, mapped) = (measured.unwrap().unwrap(), mapped.unwrap().unwrap());
        // Real root may follow the link to the file, and sees all of it.
        if rustix::process::geteuid().is_root() {
            assert!(measured.bytes(0) > BIG, "{measured:?}");
        }
        assert_eq!(mapped.files, 0);
        assert!((1..BIG).contains(&mapped.mapped), "{mapped:?}");
        // No more than the disk has lost.
        assert_eq!(mapped.bytes(100), 100);
    }

    #[test]
    fn too_much_to_look_at_is_said() {
        let folder = tempfile::tempdir().unwrap();
        let own = [std::process::id()];
        assert_eq!(held(&own, folder.path(), 3, ON).unwrap(), None);
    }
}
