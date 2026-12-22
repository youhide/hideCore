//! At the terminal, or wherever the input and output of this process lead.

use std::io::{self, IsTerminal, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};

use hidecore_core::machine::{MAX_PIECE, Piece, Pieces, Size, Terminal};
use rustix::termios::{OptionalActions, Termios, tcgetattr, tcgetwinsize, tcsetattr};
use signal_hook::consts::SIGWINCH;
use signal_hook::iterator::Signals;

/// The terminal this process is at, if its input and output both are.
pub fn terminal() -> Option<Terminal> {
    let is_at_one = io::stdin().is_terminal() && io::stdout().is_terminal();
    is_at_one.then(|| Terminal {
        kind: std::env::var("TERM").unwrap_or_default(),
        size: size(),
    })
}

/// The size the terminal has now.
pub fn size() -> Size {
    let size = tcgetwinsize(io::stdout()).ok();
    let size = size.filter(|size| size.ws_col > 0 && size.ws_row > 0);
    size.map_or(
        Size {
            columns: 80,
            rows: 24,
        },
        |size| Size {
            columns: size.ws_col,
            rows: size.ws_row,
        },
    )
}

/// Gives a program that began the input of this process, and passes on what it
/// says, until it ends. Returns its exit code. `early` is what already came of
/// `stream`, and `terminal` whether the program has a terminal.
pub fn attend(mut stream: UnixStream, early: &[u8], terminal: bool) -> io::Result<i32> {
    let mut signals = Signals::new([SIGWINCH])?;
    let raw = terminal.then(Raw::begin).transpose()?;
    let sender = Arc::new(Sender(Mutex::new(stream.try_clone()?)));
    if terminal {
        // It may have changed since the program was asked for.
        sender.send(&Piece::Resize(size()))?;
        let sender = sender.clone();
        std::thread::spawn(move || {
            for _ in signals.forever() {
                if sender.send(&Piece::Resize(size())).is_err() {
                    return;
                }
            }
        });
    }
    // Both end with this process.
    std::thread::spawn(move || sender.carry(io::stdin()));
    let ended = pass_on(&mut stream, early, &mut io::stdout(), &mut io::stderr());
    drop(raw);
    ended
}

/// Passes on what the program says until it ends, and returns its exit code.
fn pass_on(
    stream: &mut UnixStream,
    early: &[u8],
    output: &mut dyn Write,
    errors: &mut dyn Write,
) -> io::Result<i32> {
    let mut pieces = Pieces::default();
    pieces.push(early);
    let mut buffer = vec![0; MAX_PIECE];
    loop {
        while let Some(piece) = pieces.next_piece().map_err(io::Error::other)? {
            let (to, bytes): (&mut dyn Write, _) = match piece {
                Piece::Output(bytes) => (&mut *output, bytes),
                Piece::Errors(bytes) => (&mut *errors, bytes),
                Piece::Exit(code) => return Ok(code),
                Piece::Input(_) | Piece::Resize(_) => {
                    return Err(io::Error::other("the other end sent something else"));
                }
            };
            to.write_all(&bytes)?;
            to.flush()?;
        }
        match stream.read(&mut buffer) {
            Ok(0) => return Err(io::Error::other("the other end is gone")),
            Ok(read) => pieces.push(&buffer[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

struct Sender(Mutex<UnixStream>);

impl Sender {
    fn send(&self, piece: &Piece) -> io::Result<()> {
        let mut stream = self.0.lock().expect("never poisoned");
        stream.write_all(&piece.encode())
    }

    /// Passes `input` on until it ends.
    fn carry(&self, mut input: impl Read) -> io::Result<()> {
        let mut buffer = vec![0; MAX_PIECE];
        loop {
            let read = match input.read(&mut buffer) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                read => read?,
            };
            // An empty piece is the end.
            self.send(&Piece::Input(buffer[..read].to_vec()))?;
            if read == 0 {
                return Ok(());
            }
        }
    }
}

/// The terminal gives every key to the program's, until this is dropped.
struct Raw(Termios);

impl Raw {
    fn begin() -> io::Result<Self> {
        let before = tcgetattr(io::stdin())?;
        let mut raw = before.clone();
        raw.make_raw();
        tcsetattr(io::stdin(), OptionalActions::Now, &raw)?;
        Ok(Self(before))
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        let _ = tcsetattr(io::stdin(), OptionalActions::Drain, &self.0);
    }
}
