//! At the terminal, or wherever the input and output of this process lead.

use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};

use hidecore_core::machine::{MAX_PIECE, Piece, Pieces, Size, Terminal};

/// Both files have the same in them.
#[cfg_attr(unix, path = "attend/unix.rs")]
#[cfg_attr(windows, path = "attend/windows.rs")]
mod system;

use system::Stream;

/// The terminal this process is at, if its input and output both are.
pub fn terminal() -> Option<Terminal> {
    system::is_at_one().then(|| Terminal {
        kind: std::env::var("TERM").unwrap_or_default(),
        size: size(),
    })
}

/// The size the terminal has now.
pub fn size() -> Size {
    let (columns, rows) = system::size().unwrap_or((80, 24));
    Size { columns, rows }
}

/// Gives a program that began the input of this process, and passes on what it
/// says, until it ends. Returns its exit code. `early` is what already came of
/// `stream`, and `terminal` whether the program has a terminal.
pub fn attend(mut stream: Stream, early: &[u8], terminal: bool) -> io::Result<i32> {
    let sender = Arc::new(Sender(Mutex::new(stream.try_clone()?)));
    // What it starts to listen with ends with this process.
    let taken = system::take(&sender, terminal)?;
    let (mut output, mut errors) = system::outputs();
    let ended = pass_on(&mut stream, early, &mut output, &mut errors);
    drop(taken);
    ended
}

/// Passes on what the program says until it ends, and returns its exit code.
fn pass_on(
    stream: &mut impl Read,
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

struct Sender(Mutex<Stream>);

impl Sender {
    fn send(&self, piece: &Piece) -> io::Result<()> {
        let mut stream = self.0.lock().expect("never poisoned");
        stream.write_all(&piece.encode())
    }

    fn send_size(&self) -> io::Result<()> {
        self.send(&Piece::Resize(size()))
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
