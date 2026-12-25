//! Snapshots of Linux machines, on the disk (ADR 0037): each is a folder in the machine's own
//! with a copy of its files.
//!
//! What takes time is done in a folder beside the machines, whose name no machine can have.
//! It takes its place in one step, so that whatever ends the agent leaves every machine and
//! every snapshot whole, and [`recover`] sees to the rest.

use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use hidecore_core::machine::{self, Snapshot};
use rustix::fs::{
    AtFlags, CWD, RenameFlags, ioctl_ficlone, renameat_with, statat, statvfs, syncfs,
};
use serde::{Deserialize, Serialize};

use crate::copy::{self, Amount};
use crate::ids::Owner;

/// In a machine's folder and in a snapshot's: its files.
pub const ROOT: &str = "root";

/// In a machine's folder: its snapshots.
const SNAPSHOTS: &str = "snapshots";

/// In a snapshot's: what it is.
const ABOUT: &str = "snapshot.json";

/// In a folder that a machine's files are exchanged with: what that is for.
const BACK: &str = "back.json";

/// A snapshot, as its folder says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Taken {
    #[serde(flatten)]
    pub snapshot: Snapshot,
    /// Whose the files of the machine's user were.
    #[serde(default)]
    pub owner: Owner,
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

    /// Copies a machine's or a snapshot's files into it. See [`copy::counted`].
    pub fn fill(
        &self,
        from: &Path,
        whose: &dyn Fn(u32) -> u32,
        stop: &dyn Fn() -> bool,
        count: &dyn Fn(Amount),
    ) -> io::Result<()> {
        let from = copy::folder(from)?;
        copy::counted(from.as_fd(), &self.root(), whose, stop, count)
    }

    /// Waits until what was copied is on the disk.
    pub fn settle(&self) -> io::Result<()> {
        settle(&self.0)
    }

    /// Its files are a snapshot of the machine in the folder `machine` from here on.
    pub fn become_snapshot(self, machine: &Path, taken: &Taken) -> io::Result<()> {
        self.describe(machine, taken)?;
        settle(&self.0)?;
        step();
        self.move_to(&folder(machine, &taken.snapshot.name))?;
        self.stay();
        Ok(())
    }

    /// It is a machine of its own from here on, in the folder `machine`.
    pub fn become_machine(self, machine: &Path) -> io::Result<()> {
        settle(&self.0)?;
        step();
        self.move_to(machine)?;
        self.stay();
        Ok(())
    }

    /// Its files are those of the machine in the folder `machine` from here on, which does not
    /// run. The ones it had become the snapshot `keep`, or go away.
    pub fn become_files_of(self, machine: &Path, keep: Option<&Taken>) -> io::Result<()> {
        let back = Back {
            machine: machine.to_owned(),
            was: number(&machine.join(ROOT))?,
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
        renameat_with(CWD, self.root(), CWD, machine.join(ROOT), how)?;
        step();
        let kept = settle(machine).and_then(|()| {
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
            fs::DirBuilder::new().mode(0o700).create(&all)?;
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

/// Finishes what a crash interrupted, in the folder of all machines, and returns what is of no
/// use any more. What goes back to a snapshot has gone back or has not; the files the machine
/// had until then are still to become the snapshot that was asked for. Where they cannot, they
/// stay where they are.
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
