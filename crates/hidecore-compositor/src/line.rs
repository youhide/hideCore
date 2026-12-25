//! The line between a program and the library that speaks Wayland. What a program says goes through
//! here first, for three things that the library leaves to its programs: it believes that nobody
//! asks for something without a name, and ends with all of us if somebody does; it listens to one
//! program for as long as that has something to say; and it keeps every file that came with what
//! a program said, also those that no request asked for.

use std::collections::BTreeSet;
use std::io::{IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;

use rustix::cmsg_space;
use rustix::io::{Errno, Result, retry_on_intr};
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};

/// The library reads so much at once, and takes no longer request.
const LONGEST: usize = 4096;

/// Files that go with one piece of what is said. The library takes no more.
const FILES: usize = 28;

/// Files that a program may have sent and not asked for anything with. The library of a program sends
/// them ahead of the requests, of which it keeps [`LONGEST`] bytes, and the shortest has 16.
const UNASKED: usize = 512;

/// Lists of what there is, that a program may ask for. They last as long as the program.
const REGISTRIES: usize = 1024;

/// The object that is there from the start, and its request for a registry.
pub const DISPLAY: u32 = 1;
const GET_REGISTRY: u16 = 1;

/// What the display says of an error, before the connection ends, and one of the errors.
const ERROR: u32 = 0;
pub const NO_MEMORY: u32 = 2;

/// The request of a registry.
const BIND: u16 = 0;

/// The objects that we make begin here. They are all offers of a copied text, and a program asks
/// for it with a file.
const OURS: u32 = 0xff00_0000;
const RECEIVE: u16 = 1;

/// Bytes and files on their way.
#[derive(Default)]
struct Piece {
    bytes: Vec<u8>,
    files: Vec<OwnedFd>,
}

pub struct Line {
    program: OwnedFd,
    library: UnixStream,
    /// From the program, until there is a whole request.
    said: Piece,
    /// For the program, until it takes it.
    answer: Piece,
    registries: BTreeSet<u32>,
    /// Files that came, but for those that were asked for something with here.
    files: usize,
}

/// What came of listening.
#[derive(Debug, PartialEq, Eq)]
pub enum Heard {
    Nothing,
    Something,
    End,
    /// No program says this.
    Wrong(&'static str),
}

impl Line {
    /// Returns the end that is the library's, too.
    pub fn new(program: OwnedFd) -> std::io::Result<(Self, UnixStream)> {
        let (library, theirs) = UnixStream::pair()?;
        library.set_nonblocking(true)?;
        theirs.set_nonblocking(true)?;
        let line = Self {
            program,
            library,
            said: Piece::default(),
            answer: Piece::default(),
            registries: BTreeSet::new(),
            files: 0,
        };
        Ok((line, theirs))
    }

    pub fn program(&self) -> BorrowedFd<'_> {
        self.program.as_fd()
    }

    pub fn library(&self) -> BorrowedFd<'_> {
        self.library.as_fd()
    }

    /// The program has yet to take something.
    pub fn is_full(&self) -> bool {
        !self.answer.bytes.is_empty()
    }

    /// Takes one piece of what the program says, and gives the library the whole requests.
    pub fn listen(&mut self) -> Heard {
        let before = self.said.files.len();
        match receive(self.program.as_fd(), &mut self.said) {
            Ok(0) => return Heard::End,
            Ok(_) => self.files += self.said.files.len() - before,
            Err(Errno::AGAIN) => return Heard::Nothing,
            Err(_) => return Heard::End,
        }
        let whole = match self.look() {
            Ok(whole) => whole,
            Err(why) => return Heard::Wrong(why),
        };
        if whole == 0 {
            // Files that wait for a request that never ends.
            return match self.said.files.len() > UNASKED {
                true => Heard::Wrong("files that nothing asked for"),
                false => Heard::Nothing,
            };
        }
        let rest = self.said.bytes.split_off(whole);
        // The library has read all that was said before, so there is room.
        while !self.said.bytes.is_empty() {
            if send(self.library.as_fd(), &mut self.said).is_err() {
                return Heard::End;
            }
        }
        self.said.bytes = rest;
        Heard::Something
    }

    /// `asked` is how many files the program had asked something with since it is there, as far as
    /// is not known here.
    pub fn has_too_many_files(&self, asked: usize) -> bool {
        self.files.saturating_sub(asked) > UNASKED
    }

    /// Looks at each request, and says how many bytes the whole ones are.
    fn look(&mut self) -> std::result::Result<usize, &'static str> {
        let mut whole = 0;
        loop {
            let rest = &self.said.bytes[whole..];
            let word = |place: usize| {
                let word = rest.get(place..)?.first_chunk()?;
                Some(u32::from_ne_bytes(*word))
            };
            let (Some(object), Some(about)) = (word(0), word(4)) else {
                return Ok(whole);
            };
            let [request, long] = [about & 0xffff, about >> 16];
            let request = u16::try_from(request).expect("masked");
            let long = usize::try_from(long).expect("it is short");
            if !(8..=LONGEST).contains(&long) {
                return Err("a request of no such length");
            }
            if rest.len() < long {
                return Ok(whole);
            }
            let argument = |number: usize| word(8 + number * 4).filter(|_| long >= 12 + number * 4);
            if object == DISPLAY && request == GET_REGISTRY {
                self.registries.extend(argument(0));
                if self.registries.len() > REGISTRIES {
                    return Err("too many registries");
                }
            } else if self.registries.contains(&object) && request == BIND {
                // Its second argument is a name, and how long that is comes first.
                if argument(1).is_none_or(|long| long == 0) {
                    return Err("a wish without a name");
                }
            } else if object >= OURS && request == RECEIVE {
                self.files = self.files.saturating_sub(1);
            }
            whole += long;
        }
    }

    /// Gives the program what the library says, as much as it takes.
    pub fn answer(&mut self) -> Result<()> {
        loop {
            while self.is_full() {
                match send(self.program.as_fd(), &mut self.answer) {
                    Ok(()) => {}
                    Err(Errno::AGAIN) => return Ok(()),
                    Err(error) => return Err(error),
                }
            }
            match receive(self.library.as_fd(), &mut self.answer) {
                Ok(0) | Err(Errno::AGAIN) => return Ok(()),
                Ok(_) => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// The last thing that the program hears.
    pub fn say_why(&mut self, why: &str) {
        let mut text = why.as_bytes().to_vec();
        text.push(0);
        let long = u32::try_from(text.len()).expect("a sentence");
        text.resize(text.len().next_multiple_of(4), 0);
        let whole = 20 + u32::try_from(text.len()).expect("a sentence");
        let words = [DISPLAY, whole << 16 | ERROR, DISPLAY, NO_MEMORY, long];
        let words = words.iter().flat_map(|word| word.to_ne_bytes());
        self.answer.bytes.extend(words.chain(text));
        // One that does not listen does not hear it.
        let _ = send(self.program.as_fd(), &mut self.answer);
    }

    /// The library hears no more, and then lets go of the program.
    pub fn end(&self) {
        let _ = self.library.shutdown(std::net::Shutdown::Write);
    }
}

/// Adds what there is to `piece`.
fn receive(from: BorrowedFd, piece: &mut Piece) -> Result<usize> {
    let mut bytes = [0; LONGEST];
    // A program that speaks for itself may send more at once than the library's own do.
    let mut room = [MaybeUninit::uninit(); cmsg_space!(ScmRights(253))];
    let mut files = RecvAncillaryBuffer::new(&mut room);
    let flags = RecvFlags::DONTWAIT | RecvFlags::CMSG_CLOEXEC;
    let read = retry_on_intr(|| {
        let mut into = [IoSliceMut::new(&mut bytes)];
        recvmsg(from, &mut into, &mut files, flags)
    })?;
    for came in files.drain() {
        if let RecvAncillaryMessage::ScmRights(came) = came {
            piece.files.extend(came);
        }
    }
    piece.bytes.extend_from_slice(&bytes[..read.bytes]);
    Ok(read.bytes)
}

/// Sends some of `piece`, which has bytes. A file never comes later than what it is for.
fn send(to: BorrowedFd, piece: &mut Piece) -> Result<()> {
    let now = piece.files.len().min(FILES);
    let borrowed: Vec<_> = piece.files[..now].iter().map(AsFd::as_fd).collect();
    let mut room = [MaybeUninit::uninit(); cmsg_space!(ScmRights(FILES))];
    let mut files = SendAncillaryBuffer::new(&mut room);
    if now > 0 {
        files.push(SendAncillaryMessage::ScmRights(&borrowed));
    }
    let bytes = match now < piece.files.len() {
        // The others go with the bytes after it.
        true => &piece.bytes[..1],
        false => &piece.bytes[..],
    };
    let flags = SendFlags::DONTWAIT | SendFlags::NOSIGNAL;
    let bytes = [IoSlice::new(bytes)];
    let sent = retry_on_intr(|| sendmsg(to, &bytes, &mut files, flags))?;
    piece.bytes.drain(..sent);
    piece.files.drain(..now);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    fn line() -> (UnixStream, Line, UnixStream) {
        let (program, ours) = UnixStream::pair().unwrap();
        ours.set_nonblocking(true).unwrap();
        let (line, library) = Line::new(ours.into()).unwrap();
        (program, line, library)
    }

    fn request(object: u32, code: u32, words: &[u32]) -> Vec<u8> {
        let long = u32::try_from(words.len() * 4 + 8).unwrap();
        let all = [object, long << 16 | code];
        let all = all.iter().chain(words);
        all.flat_map(|word| word.to_ne_bytes()).collect()
    }

    #[test]
    fn only_whole_requests_go_on() {
        let (mut program, mut line, mut library) = line();
        let both = [request(1, 0, &[2]), request(1, 0, &[3])].concat();
        for (byte, number) in both.iter().zip(1..) {
            program.write_all(&[*byte]).unwrap();
            let is_whole = number % 12 == 0;
            let heard = match is_whole {
                true => Heard::Something,
                false => Heard::Nothing,
            };
            assert_eq!(line.listen(), heard);
        }
        let mut came = [0; 100];
        assert_eq!(library.read(&mut came).unwrap(), 24);
        assert_eq!(came[..24], both);
        assert_eq!(line.listen(), Heard::Nothing);
        drop(program);
        assert_eq!(line.listen(), Heard::End);
    }

    #[test]
    fn what_the_library_does_not_expect_stops_here() {
        let registry = request(1, 1, &[7]);
        for (then, is_wrong) in [
            (request(7, 0, &[1, 0, 1, 8]), true),
            (request(7, 0, &[1]), true),
            (request(7, 0, &[]), true),
            (request(7, 0, &[1, 1, 0, 1, 8]), false),
            // Another object's.
            (request(8, 0, &[1, 0, 1, 8]), false),
            // Too short to be one, and too long.
            (vec![7, 0, 0, 0, 0, 0, 4, 0], true),
            (vec![7, 0, 0, 0, 0, 0, 4, 16], true),
        ] {
            let (mut program, mut line, _library) = line();
            program.write_all(&registry).unwrap();
            assert_eq!(line.listen(), Heard::Something);
            program.write_all(&then).unwrap();
            let heard = line.listen();
            assert_eq!(matches!(heard, Heard::Wrong(_)), is_wrong, "{then:?}");
        }
    }

    #[test]
    fn files_stay_with_what_they_are_for() {
        let (program, mut line, library) = line();
        let file = |number: usize| {
            let (read, write) = rustix::pipe::pipe().unwrap();
            rustix::io::write(write, &number.to_ne_bytes()).unwrap();
            read
        };
        // Half a request with many files, and then the rest of it with more.
        let all = request(1, 0, &[2]);
        for (bytes, numbers) in [(&all[..5], 0..40), (&all[5..], 40..50)] {
            let mut piece = Piece {
                bytes: bytes.to_vec(),
                files: numbers.map(file).collect(),
            };
            while !piece.bytes.is_empty() {
                send(program.as_fd(), &mut piece).unwrap();
            }
        }
        while line.listen() != Heard::Something {}
        assert!(!line.has_too_many_files(0));
        let mut came = Piece::default();
        while came.bytes.len() < all.len() {
            receive(library.as_fd(), &mut came).unwrap();
        }
        assert_eq!(came.bytes, all);
        let numbers = came.files.iter().map(|file| {
            let mut number = [0; 8];
            rustix::io::read(file, &mut number).unwrap();
            usize::from_ne_bytes(number)
        });
        assert!(numbers.eq(0..50));
        assert_eq!(line.files, 50);
    }

    #[test]
    fn a_program_that_does_not_listen_is_waited_for() {
        let (mut program, mut line, mut library) = line();
        let bytes: Vec<u8> = (0..=u8::MAX).cycle().take(3 << 20).collect();
        let (mut sent, mut came) = (0, Vec::new());
        program.set_nonblocking(true).unwrap();
        while came.len() < bytes.len() {
            if let Ok(more) = library.write(&bytes[sent..]) {
                sent += more;
            }
            line.answer().unwrap();
            if line.is_full() || sent == bytes.len() {
                let mut room = [0; 10_000];
                let read = program.read(&mut room).unwrap();
                came.extend_from_slice(&room[..read]);
            }
        }
        assert!(came == bytes);
    }
}
