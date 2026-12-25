//! What goes through the stream: commands from Linux, and the answers to them.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt};

/// Every command begins with as much, and every answer.
const HEADER: usize = 48;
const SUBMIT: u32 = 1;
const UNLINK: u32 = 2;
const SUBMITTED: u32 = 3;
const UNLINKED: u32 = 4;

/// The device refuses: "Broken pipe" for Linux.
pub const REFUSED: i32 = -32;
/// It was taken back in time.
const TAKEN_BACK: i32 = -104;

/// The most that one command may bring or ask for. The adapter's own are far smaller.
const LONGEST: u32 = 16 << 10;

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// Linux has something to say to the device, or to hear from it.
    Submit(Submit),
    /// It no longer waits for what it asked with the number `of`.
    Unlink { number: u32, of: u32 },
}

#[derive(Debug, PartialEq, Eq)]
pub struct Submit {
    pub number: u32,
    pub endpoint: u32,
    /// Whether it waits to hear something, and how much of it at most.
    pub wants: Option<usize>,
    pub setup: [u8; 8],
    pub data: Vec<u8>,
}

/// Reads commands. One that was given up in the middle of [`Self::next`] loses nothing.
#[derive(Default)]
pub struct Commands {
    came: Vec<u8>,
}

impl Commands {
    /// The next one, or `None` at the end of the stream.
    pub async fn next(
        &mut self,
        stream: &mut (impl AsyncRead + Unpin),
    ) -> io::Result<Option<Command>> {
        loop {
            if let Some((command, len)) = parse(&self.came)? {
                self.came.drain(..len);
                return Ok(Some(command));
            }
            self.came.reserve(4096);
            if stream.read_buf(&mut self.came).await? == 0 {
                return match self.came.is_empty() {
                    true => Ok(None),
                    false => Err(io::ErrorKind::UnexpectedEof.into()),
                };
            }
        }
    }
}

/// The first command in `bytes` and its length, if all of it is there.
fn parse(bytes: &[u8]) -> io::Result<Option<(Command, usize)>> {
    let Some(header) = bytes.first_chunk::<HEADER>() else {
        return Ok(None);
    };
    let word = |at: usize| {
        let word = header[at..].first_chunk().expect("within the header");
        u32::from_be_bytes(*word)
    };
    let number = word(4);
    match word(0) {
        UNLINK => {
            let of = word(20);
            Ok(Some((Command::Unlink { number, of }, HEADER)))
        }
        SUBMIT => {
            let len = word(24);
            if len > LONGEST {
                return Err(wrong(format!("one command with {len} bytes")));
            }
            // Several packets at set times, as for sound. Not all kernels say none in one way.
            if !matches!(word(32), 0 | u32::MAX) {
                return Err(wrong("packets at set times".to_owned()));
            }
            let len = len as usize;
            let (wants, end) = match word(12) {
                0 => (None, HEADER + len),
                1 => (Some(len), HEADER),
                other => return Err(wrong(format!("the direction {other}"))),
            };
            let Some(data) = bytes.get(HEADER..end) else {
                return Ok(None);
            };
            let submit = Submit {
                number,
                endpoint: word(16),
                wants,
                setup: *header[40..].first_chunk().expect("the header's last"),
                data: data.to_vec(),
            };
            Ok(Some((Command::Submit(submit), end)))
        }
        other => Err(wrong(format!("the command {other}"))),
    }
}

pub fn wrong(what: String) -> io::Error {
    let message = format!("Linux sent {what}, which a serial adapter is never sent");
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Answers a [`Submit`]: `len` bytes were taken, or those of `data` are what it wanted.
pub fn submitted(to: &mut Vec<u8>, number: u32, status: i32, len: usize, data: &[u8]) {
    answer(to, SUBMITTED, number, status, len as u32);
    to.extend_from_slice(data);
}

/// Answers a [`Command::Unlink`].
pub fn unlinked(to: &mut Vec<u8>, number: u32, in_time: bool) {
    let status = if in_time { TAKEN_BACK } else { 0 };
    answer(to, UNLINKED, number, status, 0);
}

fn answer(to: &mut Vec<u8>, kind: u32, number: u32, status: i32, len: u32) {
    let begin = to.len();
    for word in [kind, number, 0, 0, 0, status as u32, len] {
        to.extend_from_slice(&word.to_be_bytes());
    }
    to.resize(begin + HEADER, 0);
}
