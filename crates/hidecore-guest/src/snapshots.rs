//! Snapshots on the disk, of Linux machines (ADR 0037) and of Docker's volumes (ADR 0051): each
//! is a folder with a copy of the files, in the machine's own folder or in one for the volume.
//!
//! What takes time is done in a folder beside those, whose name none of them can have.
//! It takes its place in one step, so that whatever ends the agent leaves every machine and
//! every snapshot whole, and [`recover`] sees to the rest.

use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use hidecore_core::machine::{self, Progress, Snapshot};
use hidecore_core::volumes::OfVolume;
use rustix::fs::{
    AtFlags, CWD, RenameFlags, ioctl_ficlone, renameat_with, statat, statvfs, syncfs,
};
use serde::{Deserialize, Serialize};

use crate::copy::{self, Amount, How};
use crate::ids::Owner;

/// In a machine's folder and in a snapshot's: its files.
pub const ROOT: &str = "root";

/// In a machine's folder: its snapshots.
const SNAPSHOTS: &str = "snapshots";

/// In a snapshot's: what it is.
const ABOUT: &str = "snapshot.json";

/// In a folder that a machine's files are exchanged with: what that is for.
const BACK: &str = "back.json";

/// Between two words about how much is copied.
const TELL: Duration = Duration::from_millis(100);

/// Whom to tell how it goes, and whether anyone still waits for it.
pub struct Asker<'a> {
    pub tell: &'a mut dyn FnMut(Progress),
    pub gone: &'a Arc<AtomicBool>,
    /// What may be taken of the host's disk, where that is another one.
    pub room: Option<u64>,
}

impl Asker<'_> {
    pub fn step(&mut self, text: impl Into<String>) {
        (self.tell)(Progress::Step { text: text.into() });
    }

    /// Copies files into the new folder `to`, and tells how many of `total` bytes there are.
    /// Returns what they take. The count of `how` is this one's.
    pub fn copy(
        &mut self,
        from: &Path,
        to: &Path,
        total: Option<u64>,
        how: &How,
    ) -> io::Result<u64> {
        let copied = std::cell::Cell::new(Amount::default());
        let told = std::cell::Cell::new(Instant::now());
        let tell = std::cell::RefCell::new(&mut *self.tell);
        let count = |more| {
            let mut now = copied.get();
            now += more;
            copied.set(now);
            if let Some(total) = total
                && told.get().elapsed() >= TELL
            {
                told.set(Instant::now());
                let done = now.bytes.min(total);
                tell.borrow_mut()(Progress::Bytes { done, total });
            }
        };
        let from = copy::folder(from)?;
        copy::counted(
            from.as_fd(),
            to,
            &How {
                count: &count,
                ..*how
            },
        )?;
        Ok(copied.get().bytes)
    }

    /// Fails if `size` more bytes leave too little free of the disk that `folder` is on.
    pub fn has_room(&self, size: u64, folder: &Path) -> io::Result<()> {
        let here = room(folder)?;
        let room = self.room.map_or(here, |room| room.min(here));
        if size <= room {
            return Ok(());
        }
        // As the app and the command round it.
        let megabytes = (size + 500_000) / 1_000_000;
        Err(io::Error::new(
            io::ErrorKind::StorageFull,
            format!(
                "a copy of its files takes {megabytes} MB, and the disk has only {} MB for it",
                room / 1_000_000
            ),
        ))
    }
}

/// Whoever asked for it left, or the engine ends.
pub fn given_up() -> io::Error {
    io::Error::other("stopped")
}

/// A snapshot, as its folder says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Taken {
    #[serde(flatten)]
    pub snapshot: Snapshot,
    /// Whose the files of the machine's user were.
    #[serde(default)]
    pub owner: Owner,
    /// Of a volume: what that was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<OfVolume>,
}

impl Taken {
    /// One of now.
    pub fn new(name: &str, size: u64, owner: Owner) -> Self {
        let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        Self {
            snapshot: Snapshot {
                name: name.to_owned(),
                at: since.unwrap_or_default().as_secs(),
                size,
            },
            owner,
            volume: None,
        }
    }
}

/// Where a snapshot of the machine in the folder `machine` is.
pub fn folder(machine: &Path, name: &str) -> PathBuf {
    machine.join(SNAPSHOTS).join(name)
}

/// The snapshots of a machine, the oldest first. One that cannot be read is left out, and stays.
pub fn list(machine: &Path) -> Vec<Taken> {
    let folders = fs::read_dir(machine.join(SNAPSHOTS));
    let read = |folder: PathBuf| -> io::Result<Taken> {
        let taken: Taken = read(&folder.join(ABOUT))?;
        // It is found by its folder.
        match folder.file_name().and_then(|name| name.to_str()) {
            Some(name) if name == taken.snapshot.name => Ok(taken),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    };
    let folders = folders.into_iter().flatten().flatten();
    let mut all: Vec<_> = folders.filter_map(|one| read(one.path()).ok()).collect();
    all.sort_by(|a, b| {
        let key = |one: &Taken| (one.snapshot.at, one.snapshot.name.clone());
        key(a).cmp(&key(b))
    });
    all
}

/// Whether two files in `folder` can have the same blocks.
pub fn clones(folder: &Path) -> bool {
    let (one, two) = (folder.join(".clones-1"), folder.join(".clones-2"));
    let try_it = || -> io::Result<()> {
        // More than what a disk keeps with a file's name.
        fs::write(&one, [7; 64 << 10])?;
        Ok(ioctl_ficlone(File::create(&two)?, File::open(&one)?)?)
    };
    let can = try_it().is_ok();
    for file in [one, two] {
        let _ = fs::remove_file(file);
    }
    can
}

/// What may be taken of the disk that `folder` is on.
pub fn room(folder: &Path) -> io::Result<u64> {
    let disk = statvfs(folder)?;
    Ok(machine::room(
        disk.f_bavail * disk.f_frsize,
        disk.f_blocks * disk.f_frsize,
    ))
}

/// A folder beside the machines, for what is to be one or a snapshot. What is left in it goes
/// with this.
pub struct Beside(PathBuf);

impl Beside {
    pub fn new(machines: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);

        // Not one that an earlier run left, and that is being deleted.
        let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let begun = since.unwrap_or_default().as_nanos();
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let folder = machines.join(format!(".beside-{begun}-{number}"));
        fs::DirBuilder::new().mode(0o700).create(&folder)?;
        Ok(Self(folder))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn root(&self) -> PathBuf {
        self.0.join(ROOT)
    }

    /// Waits until what was copied is on the disk.
    pub fn settle(&self) -> io::Result<()> {
        settle(&self.0)
    }

    /// Its files are a snapshot of the machine in the folder `machine` from here on, unless
    /// `stop` says to give it up. That it is on the disk may take a while.
    pub fn become_snapshot(
        self,
        machine: &Path,
        taken: &Taken,
        stop: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        self.describe(machine, taken)?;
        settle(&self.0)?;
        if stop() {
            return Err(given_up());
        }
        step();
        self.move_to(&folder(machine, &taken.snapshot.name))?;
        self.stay();
        Ok(())
    }

    /// It is a machine of its own from here on, in the folder `machine`, unless `stop` says to
    /// give it up.
    pub fn become_machine(self, machine: &Path, stop: &dyn Fn() -> bool) -> io::Result<()> {
        settle(&self.0)?;
        if stop() {
            return Err(given_up());
        }
        step();
        self.move_to(machine)?;
        self.stay();
        Ok(())
    }

    /// Its files are those of the machine in the folder `machine` from here on, which does not
    /// run. The ones it had become the snapshot `keep`, or go away.
    pub fn become_files_of(self, machine: &Path, keep: Option<&Taken>) -> io::Result<()> {
        self.become_files(&machine.join(ROOT), machine, keep)
    }

    /// The same, for files that are in `files`, on the same disk as the folder of whose they are.
    pub fn become_files(
        self,
        files: &Path,
        machine: &Path,
        keep: Option<&Taken>,
    ) -> io::Result<()> {
        let back = Back {
            machine: machine.to_owned(),
            was: number(files)?,
            keep: keep.map(|taken| taken.snapshot.name.clone()),
        };
        if let Some(taken) = keep {
            self.describe(machine, taken)?;
        }
        write(&self.0.join(BACK), &back)?;
        // All of it, before any of it counts.
        settle(&self.0)?;
        step();
        let how = RenameFlags::EXCHANGE;
        renameat_with(CWD, self.root(), CWD, files, how)?;
        step();
        // The folder that they are in may be all there is of a volume.
        let kept = settle(files).and_then(|()| {
            step();
            back.keep
                .map_or(Ok(()), |name| self.move_to(&folder(machine, &name)))
        });
        if keep.is_some() {
            // In its place, or it stays for `recover` to put it there.
            self.stay();
        }
        kept
    }

    /// Writes down which snapshot of a machine it is to be.
    fn describe(&self, machine: &Path, taken: &Taken) -> io::Result<()> {
        let all = machine.join(SNAPSHOTS);
        if !all.is_dir() {
            // A volume has no folder here before its first one.
            fs::DirBuilder::new()
                .mode(0o700)
                .recursive(true)
                .create(&all)?;
        }
        write(&self.0.join(ABOUT), taken)
    }

    fn move_to(&self, place: &Path) -> io::Result<()> {
        renameat_with(CWD, &self.0, CWD, place, RenameFlags::NOREPLACE)?;
        step();
        settle(place)
    }

    /// Nothing of it is to go any more.
    fn stay(self) {
        std::mem::forget(self);
    }
}

impl Drop for Beside {
    fn drop(&mut self) {
        let folder = std::mem::take(&mut self.0);
        std::thread::spawn(move || {
            // The next start of the agent sees to what cannot go now.
            let _ = fs::remove_dir_all(folder);
        });
    }
}

/// What a folder beside a machine was to be exchanged for.
#[derive(Serialize, Deserialize)]
struct Back {
    machine: PathBuf,
    /// Which folder the machine's files were in, by its number on the disk: in the one
    /// beside it, they were exchanged.
    was: u64,
    /// The snapshot that its files become.
    keep: Option<String>,
}

/// Finishes what a crash interrupted, in the folder of all machines or in that of all volumes
/// with snapshots, and returns what is of no use any more. What goes back to a snapshot has gone
/// back or has not; the files that were there until then are still to become the snapshot that
/// was asked for. Where they cannot, they stay where they are.
pub fn recover(machines: &Path) -> io::Result<Vec<PathBuf>> {
    let mut left = Vec::new();
    for entry in fs::read_dir(machines)? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().as_encoded_bytes();
        if !name.starts_with(b".") {
            continue;
        }
        let kept = read::<Back>(&path.join(BACK)).and_then(|back| {
            let exchanged = number(&path.join(ROOT))? == back.was;
            let Some(keep) = back.keep.filter(|_| exchanged) else {
                return Ok(false);
            };
            // The machines may be elsewhere now, and are beside each other still.
            let machine = machines.join(back.machine.file_name().unwrap_or_default());
            renameat_with(
                CWD,
                &path,
                CWD,
                folder(&machine, &keep),
                RenameFlags::NOREPLACE,
            )?;
            Ok(true)
        });
        match kept {
            Ok(true) => {}
            Ok(false) => left.push(path),
            // It was not to go back to anything, or its machine is gone.
            Err(error) if error.kind() == io::ErrorKind::NotFound => left.push(path),
            // What the user asked to keep may be in it.
            Err(error) => eprintln!("hidecore-guest: {} stays: {error}", path.display()),
        }
    }
    Ok(left)
}

/// Deletes a snapshot in the folder `machine`, which is one of `all`. It is gone at once, and
/// its space comes back in the background.
pub fn delete(all: &Path, machine: &Path, name: &str) -> io::Result<()> {
    let beside = Beside::new(all)?;
    fs::rename(folder(machine, name), beside.root())?;
    step();
    // Without the last one there is nothing to say of a volume.
    if fs::remove_dir(machine.join(SNAPSHOTS)).is_ok() {
        step();
        let _ = fs::remove_dir(machine);
    }
    Ok(())
}

/// Which folder it is, whatever it is called.
fn number(folder: &Path) -> io::Result<u64> {
    Ok(statat(CWD, folder, AtFlags::SYMLINK_NOFOLLOW)?.st_ino)
}

/// Waits until all that was written to the disk of `folder` is there.
fn settle(folder: &Path) -> io::Result<()> {
    Ok(syncfs(File::open(folder)?)?)
}

fn read<T: for<'a> Deserialize<'a>>(file: &Path) -> io::Result<T> {
    serde_json::from_slice(&fs::read(file)?).map_err(io::Error::other)
}

/// Writes a file whole or not at all, and has it on the disk.
pub fn write(file: &Path, what: &impl Serialize) -> io::Result<()> {
    let new = file.with_extension("json.new");
    let mut to = File::create(&new)?;
    to.write_all(&serde_json::to_vec_pretty(what).map_err(io::Error::other)?)?;
    to.sync_all()?;
    fs::rename(&new, file)
}

/// Between two changes of the disk. The tests end the agent here.
fn step() {
    #[cfg(test)]
    tests::step();
}

#[cfg(test)]
mod tests;
