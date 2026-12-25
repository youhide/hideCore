//! Giving back what the engine's disk no longer needs (ADR 0033, 8). Only on Windows is it
//! something to ask for: elsewhere the disk does so by itself, or there is none.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// What is said to whoever wants the engine meanwhile.
pub const COMPACTING: &str =
    "hideCore is giving space back to Windows, and Docker answers again when that is done";

/// What is said to whoever wants hideCore itself to end meanwhile.
pub const STAYS: &str = "hideCore is giving space back to Windows, and nothing may touch its disk \
                         meanwhile: it stops only once that is done. Try again in some minutes";

/// What is done, in order, as [`Progress::Step`](crate::machine::Progress::Step) tells it.
pub const LOOKING: &str = "Looking at what is there";
/// The last step in which nothing changes yet: it ends if who asked for it leaves.
pub const TELLING: &str = "Telling Windows what is free";
pub const STOPPING: &str = "Stopping hideCore";
/// It goes on with where to.
pub const COPYING: &str = "Copying the disk";
pub const COMPARING: &str = "Comparing the copy with the disk";
pub const GIVING: &str = "Giving the space back to Windows";
/// Also after one that failed.
pub const STARTING: &str = "Starting hideCore again";
pub const CHECKING: &str = "Looking whether all of it is there";

/// All steps, those of a copy only where one is made.
pub fn steps(with_copy: bool) -> Vec<&'static str> {
    let copy: &[&str] = if with_copy {
        &[COPYING, COMPARING]
    } else {
        &[]
    };
    [
        &[LOOKING, TELLING, STOPPING],
        copy,
        &[GIVING, STARTING, CHECKING],
    ]
    .concat()
}

/// The disk as it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskUse {
    /// Where its file is.
    pub file: String,
    /// What the file takes, in bytes.
    pub takes: u64,
    /// What is in it.
    pub holds: u64,
    /// Where a copy of the file has room, the best place first.
    pub places: Vec<CopyPlace>,
    /// The other distributions that run now. Their new terminals wait for a while.
    pub others: Vec<String>,
}

impl DiskUse {
    /// About how much can come back.
    pub fn spare(&self) -> u64 {
        /// What ext4 writes for itself and does not count, most of it its journal. The file never
        /// had less than that more than was in it.
        const ITS_OWN: u64 = 1 << 30;
        self.takes.saturating_sub(self.holds + ITS_OWN)
    }
}

/// What the folder for a copy is called on another drive.
pub const COPY_FOLDER: &str = "hideCore copy";

/// A copy of the disk's file, as it is written down beside the disk for as long as it is there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Copied<T> {
    pub file: PathBuf,
    /// Which file it is: the drive's number, and the file's there. One that took its name since is
    /// not hideCore's to delete.
    pub identity: (u64, [u64; 2]),
    /// Whether its folder was made for it.
    pub made_folder: bool,
    pub stage: Stage,
    /// What there was then.
    pub before: T,
}

/// How far it came with the disk that a copy is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// The copy is not whole yet, and the disk as it was.
    Copying,
    /// The copy is whole. Nobody knows how the disk is, until WSL says that it worked.
    Whole,
    /// It worked. What is left is to look whether all is there.
    Compacted,
}

impl<T> Copied<T> {
    /// For the user, where hideCore does not know enough to delete it.
    pub fn stays(&self) -> String {
        format!(
            "The disk as it was before is {}. Once you have seen that nothing is missing in \
             hideCore, delete that file",
            self.file.display()
        )
    }
}

/// A folder for a copy of the disk's file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyPlace {
    pub folder: String,
    /// It is in hideCore's own folder, beside the disk, where all of the user's data is already.
    pub is_beside: bool,
    /// What its drive has free, in bytes.
    pub free: u64,
}

/// What came of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Compacted {
    /// What the disk's file took, in bytes, and what it takes now.
    pub before: u64,
    pub after: u64,
}
