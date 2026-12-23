//! Where the program runs.

use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use hidecore_core::machine::{MAX_PIECE, Piece, Pieces};

use crate::Stream;

/// Both files have the same in them.
#[cfg_attr(unix, path = "program/unix.rs")]
#[cfg_attr(windows, path = "program/windows.rs")]
mod system;

pub use system::Held;
#[cfg(unix)]
pub use system::resize;
use system::{Reader, hang_up, more_comes, set_size, typed};

/// How often a program is told to end whose client left.
const AGAIN: Duration = Duration::from_millis(200);

/// A program that began.
pub struct Program {
    /// Waits for its end, and says its exit code.
    pub exit: Box<dyn FnOnce() -> i32 + Send>,
    /// Where its input goes.
    pub input: Option<File>,
    pub output: File,
    /// Without a terminal, which has one stream for both.
    pub errors: Option<File>,
    /// Whether its input and output are a terminal.
    pub terminal: bool,
    /// What its terminal needs to be there until the program ended.
    pub held: Option<Held>,
}

impl Program {
    /// Carries the program to its end over `client`. If the client leaves in the
    /// middle `end` is called, which has to end the program, with how often that
    /// was. Blocking.
    pub fn carry(self, client: Stream, end: impl Fn(u32) + Send + Sync) -> io::Result<()> {
        let to_client = Mutex::new(client.try_clone()?);
        let send = |piece: Piece| {
            let mut client = to_client.lock().expect("never poisoned");
            client.write_all(&piece.encode())
        };
        // When the program ended, so that nobody waits for what it left running
        // with its output.
        let ended = OnceLock::new();
        let ended = &ended;
        let pass_on = |from: File, reader: &Reader, piece: fn(Vec<u8>) -> Piece| {
            let mut from = from;
            reader.begin();
            let mut buffer = vec![0; MAX_PIECE];
            // A terminal that nobody has open any more is an error to read.
            while more_comes(&from, ended)
                && let Ok(len @ 1..) = from.read(&mut buffer)
            {
                if send(piece(buffer[..len].to_vec())).is_err() {
                    break;
                }
            }
        };
        let over = AtomicBool::new(false);
        let (over, end) = (&over, &end);
        let Self {
            exit,
            input,
            output,
            errors,
            terminal,
            held,
        } = self;
        let held = &Mutex::new(held);
        let readers = [Reader::default(), Reader::default()];
        let [one, other] = &readers;
        std::thread::scope(|scope| {
            let output = scope.spawn(|| pass_on(output, one, Piece::Output));
            let errors = errors.map(|errors| scope.spawn(|| pass_on(errors, other, Piece::Errors)));
            let hearing = client.try_clone()?;
            scope.spawn(move || {
                hear(hearing, input, held, terminal);
                // The client left in the middle: so does the program. It may be
                // only starting, so it is told until it is over.
                for times in 0.. {
                    if over.load(Ordering::SeqCst) {
                        break;
                    }
                    if times == 0 {
                        hang_up(held);
                    }
                    end(times);
                    std::thread::sleep(AGAIN);
                }
            });
            let code = exit();
            let _ = ended.set(Instant::now());
            let held = held.lock().expect("never poisoned").take();
            drop(held);
            // All it said, before that it ended.
            one.finish(output, terminal);
            if let Some(errors) = errors {
                other.finish(errors, false);
            }
            let _ = send(Piece::Exit(code));
            over.store(true, Ordering::SeqCst);
            client.shutdown(std::net::Shutdown::Both)
        })
    }
}

/// Gives the program what the client sends, until either is gone.
fn hear(mut client: Stream, mut input: Option<File>, held: &Mutex<Option<Held>>, terminal: bool) {
    let mut pieces = Pieces::default();
    let mut buffer = vec![0; MAX_PIECE];
    loop {
        match pieces.next_piece() {
            Ok(Some(Piece::Input(bytes))) => {
                if !bytes.is_empty() {
                    if let Some(input) = &mut input {
                        typed(held, &bytes);
                        // It may not want any more.
                        let _ = input.write_all(&bytes);
                    }
                } else if !terminal {
                    input = None;
                }
                continue;
            }
            Ok(Some(Piece::Resize(size))) => {
                if let Some(input) = input.as_ref().filter(|_| terminal) {
                    let _ = set_size(input, held, size);
                }
                continue;
            }
            Ok(None) => {}
            Ok(Some(_)) | Err(_) => return,
        }
        match client.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(len) => pieces.push(&buffer[..len]),
        }
    }
}
