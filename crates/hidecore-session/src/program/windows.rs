//! Windows, where a terminal is a console, and a pipe says nothing of itself while somebody
//! reads it.

use std::fs::File;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::ScopedJoinHandle;
use std::time::{Duration, Instant};

use hidecore_core::machine::Size;
use hidecore_platform::windows::Waiting;
use hidecore_platform::windows::pseudo::{AT_THE_TOP, Console};

const LAST_WORDS: Duration = Duration::from_secs(1);

/// The console: what is said in it ends only once it is closed.
pub struct Held {
    console: Console,
    /// Whether the terminal has said where its cursor is.
    answered: Arc<AtomicBool>,
}

impl Held {
    /// `input` is where the keys go. The console asks the terminal for its cursor and waits: if
    /// that is none that answers, this does.
    pub fn new(console: Console, mut input: File) -> Self {
        const PATIENCE: Duration = Duration::from_secs(1);
        let answered = Arc::new(AtomicBool::new(false));
        std::thread::spawn({
            let answered = answered.clone();
            move || {
                std::thread::sleep(PATIENCE);
                if !answered.swap(true, Ordering::SeqCst) {
                    let _ = input.write_all(AT_THE_TOP);
                }
            }
        });
        Self { console, answered }
    }
}

/// Something was typed, which may be the terminal's answer.
pub fn typed(held: &Mutex<Option<Held>>, bytes: &[u8]) {
    let says_where = |bytes: &[u8]| {
        let numbers = |byte: &&u8| byte.is_ascii_digit() || **byte == b';';
        let after = bytes.strip_prefix(b"\x1b[");
        after.is_some_and(|after| after.iter().find(|byte| !numbers(byte)) == Some(&b'R'))
    };
    if let Some(held) = &*held.lock().expect("never poisoned")
        && !held.answered.load(Ordering::SeqCst)
        && (0..bytes.len()).any(|at| says_where(&bytes[at..]))
    {
        held.answered.store(true, Ordering::SeqCst);
    }
}

pub fn set_size(_: &File, held: &Mutex<Option<Held>>, size: Size) -> io::Result<()> {
    match &*held.lock().expect("never poisoned") {
        Some(held) => held.console.resize((size.columns, size.rows)),
        None => Ok(()),
    }
}

/// Closes the console, which tells the programs in it to end.
pub fn hang_up(held: &Mutex<Option<Held>>) {
    let held = held.lock().expect("never poisoned").take();
    // Some versions of Windows wait there until they did.
    std::thread::spawn(move || drop(held));
}

/// Who reads what a program says.
#[derive(Default)]
pub struct Reader(OnceLock<Waiting>);

impl Reader {
    /// To be called by the thread that reads.
    pub fn begin(&self) {
        if let Ok(waiting) = Waiting::here() {
            let _ = self.0.set(waiting);
        }
    }

    /// Once the program ended all that it said is in the pipe. So whoever waits then does so
    /// for what it left running, which may go on for ever. But with a terminal the console
    /// still writes what was said last, and then closes the pipe itself.
    pub fn finish(&self, thread: ScopedJoinHandle<()>, terminal: bool) {
        let ended = Instant::now();
        while !thread.is_finished() {
            let is_late = !terminal || ended.elapsed() > LAST_WORDS;
            if let Some(waiting) = self.0.get().filter(|_| is_late) {
                waiting.give_up();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let _ = thread.join();
    }
}

/// Whether to go on reading: not for long after the program ended.
pub fn more_comes(_: &File, ended: &OnceLock<Instant>) -> bool {
    ended.get().is_none_or(|ended| ended.elapsed() < LAST_WORDS)
}
