//! Where the program runs.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use hidecore_core::machine::{MAX_PIECE, Piece, Pieces, Size};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use rustix::termios::{Winsize, tcsetwinsize};
use rustix::time::Timespec;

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
    /// The program's end of its terminal, if that is only opened later: ours
    /// fails to read while nobody has that one open.
    pub held: Option<OwnedFd>,
}

pub fn resize(terminal: impl AsFd, size: Size) -> io::Result<()> {
    let size = Winsize {
        ws_row: size.rows,
        ws_col: size.columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    Ok(tcsetwinsize(terminal, size)?)
}

impl Program {
    /// Carries the program to its end over `client`. If the client leaves in the
    /// middle `end` is called, which has to end the program, with how often that
    /// was. Blocking.
    pub fn carry(self, client: UnixStream, end: impl Fn(u32) + Send + Sync) -> io::Result<()> {
        let to_client = Mutex::new(client.try_clone()?);
        let send = |piece: Piece| {
            let mut client = to_client.lock().expect("never poisoned");
            client.write_all(&piece.encode())
        };
        // When the program ended, so that nobody waits for what it left running
        // with its output.
        let ended = OnceLock::new();
        let ended = &ended;
        let pass_on = |from: File, piece: fn(Vec<u8>) -> Piece| {
            let mut from = from;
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
        std::thread::scope(|scope| {
            let output = scope.spawn(|| pass_on(output, Piece::Output));
            let errors = errors.map(|errors| scope.spawn(|| pass_on(errors, Piece::Errors)));
            let hearing = client.try_clone()?;
            scope.spawn(move || {
                hear(hearing, input, terminal);
                // The client left in the middle: so does the program. It may be
                // only starting, so it is told until it is over.
                for times in 0.. {
                    if over.load(Ordering::SeqCst) {
                        break;
                    }
                    end(times);
                    std::thread::sleep(AGAIN);
                }
            });
            let code = exit();
            let _ = ended.set(Instant::now());
            drop(held);
            // All it said, before that it ended.
            let _ = output.join();
            let _ = errors.map(std::thread::ScopedJoinHandle::join);
            let _ = send(Piece::Exit(code));
            over.store(true, Ordering::SeqCst);
            client.shutdown(std::net::Shutdown::Both)
        })
    }
}

/// Waits until there is something to read, or nothing more to wait for: the
/// program ended, and what it said is all read. What it left running may go on
/// for ever.
fn more_comes(from: &File, ended: &OnceLock<Instant>) -> bool {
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

/// Gives the program what the client sends, until either is gone.
fn hear(mut client: UnixStream, mut input: Option<File>, terminal: bool) {
    let mut pieces = Pieces::default();
    let mut buffer = vec![0; MAX_PIECE];
    loop {
        match pieces.next_piece() {
            Ok(Some(Piece::Input(bytes))) => {
                if !bytes.is_empty() {
                    if let Some(input) = &mut input {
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
                    let _ = resize(input, size);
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
