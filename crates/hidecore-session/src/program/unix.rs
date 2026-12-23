//! macOS and Linux, where a terminal is one file.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::{Mutex, OnceLock};
use std::thread::ScopedJoinHandle;
use std::time::{Duration, Instant};

use hidecore_core::machine::Size;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use rustix::termios::{Winsize, tcsetwinsize};
use rustix::time::Timespec;

/// The program's end of its terminal, if that is only opened later: ours fails to read while
/// nobody has that one open.
pub type Held = OwnedFd;

pub fn resize(terminal: impl AsFd, size: Size) -> io::Result<()> {
    let size = Winsize {
        ws_row: size.rows,
        ws_col: size.columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    Ok(tcsetwinsize(terminal, size)?)
}

pub fn set_size(terminal: &File, _: &Mutex<Option<Held>>, size: Size) -> io::Result<()> {
    resize(terminal, size)
}

/// Something was typed.
pub fn typed(_: &Mutex<Option<Held>>, _: &[u8]) {}

/// The signal says it.
pub fn hang_up(_: &Mutex<Option<Held>>) {}

/// Who reads what a program says. [`more_comes`] knows when to stop.
#[derive(Default)]
pub struct Reader(());

impl Reader {
    pub fn begin(&self) {}

    pub fn finish(&self, thread: ScopedJoinHandle<()>, _: bool) {
        let _ = thread.join();
    }
}

/// Waits until there is something to read, or nothing more to wait for: the
/// program ended, and what it said is all read. What it left running may go on
/// for ever.
pub fn more_comes(from: &File, ended: &OnceLock<Instant>) -> bool {
    const LAST_WORDS: Duration = Duration::from_secs(1);
    loop {
        let after = ended.get().map(Instant::elapsed);
        if after.is_some_and(|after| after > LAST_WORDS) {
            return false;
        }
        let wait = Timespec {
            tv_sec: 0,
            tv_nsec: 50_000_000,
        };
        match poll(&mut [PollFd::new(from, PollFlags::IN)], Some(&wait)) {
            Ok(0) if after.is_some() => return false,
            Ok(0) | Err(Errno::INTR) => {}
            // Also at its end, which reading says.
            _ => return true,
        }
    }
}
