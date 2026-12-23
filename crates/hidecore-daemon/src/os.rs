//! What the daemon does in each system's own way, and the only place where its code asks
//! which system it is on for more than a word. Both files have the same functions.

use hidecore_core::machine::Share;

#[cfg_attr(unix, path = "os/unix.rs")]
#[cfg_attr(windows, path = "os/windows.rs")]
mod system;

pub use system::{
    Folders, begin, browser, claim, log_to_file, own_folders, path_here, prepare, run, told_to_end,
};

/// Where a machine's command is to run.
#[cfg_attr(windows, expect(dead_code, reason = "no command runs there yet"))]
pub struct Folder<'a> {
    /// Where it was asked for, in the machine.
    pub there: Option<&'a str>,
    /// What the machine has from here.
    pub shares: &'a [Share],
    /// What it does not see of that.
    pub hidden: &'a [String],
}
