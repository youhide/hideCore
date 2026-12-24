//! Giving back what the engine's disk no longer needs (ADR 0033, 8). Only on Windows is it
//! something to ask for: elsewhere the disk does so by itself, or there is none.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// What is said to whoever wants the engine meanwhile.
pub const COMPACTING: &str =
    "hideCore is giving space back to Windows, and Docker answers again when that is done";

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
        self.takes.saturating_sub(self.holds)
    }
}

/// What the folder for a copy is called on another drive.
pub const COPY_FOLDER: &str = "hideCore copy";

/// A copy of the disk's file, as it is written down beside the disk for as long as it is there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Copied<T> {
    pub file: PathBuf,
    /// Which file it is. One that took its name since is not hideCore's to delete.
    pub identity: (u64, u64),
    /// Whether its folder was made for it.
    pub made_folder: bool,
    /// Without this the disk was not touched yet.
    pub whole: bool,
    /// What there was then.
    pub before: T,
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
