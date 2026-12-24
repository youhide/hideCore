//! Giving back what the engine's disk no longer needs (ADR 0033, 8). Only on Windows is it
//! something to ask for: elsewhere the disk does so by itself, or there is none.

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

/// A folder for a copy of the disk's file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyPlace {
    pub folder: String,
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
