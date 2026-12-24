//! Volumes as the guest's agent copies them (ADR 0044): their files as a tar, out of one and
//! into a new one, and one into another. Closing the connection gives it up, and then
//! nothing of a new volume stays.

use std::io::{self, BufReader, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use hidecore_core::files::{FileFrame, read_frame, write_data, write_message};
use hidecore_core::protocol::ClientMessage;
use hidecore_core::volumes::{NewVolume, PIECE, VolumeJob, VolumeReply, VolumeRequest};
use hidecore_platform::ipc::BlockingStream as Socket;

use crate::control::Client;
use crate::docker::Stopper;

/// A job that the agent has taken on.
pub struct Tape {
    socket: Socket,
    input: BufReader<Socket>,
}

impl Tape {
    fn begin(control: &Path, job: VolumeJob) -> io::Result<Self> {
        let mut client =
            Client::connect(control)?.ok_or_else(|| io::Error::other("hideCore is not running"))?;
        client
            .ask(&ClientMessage::Volume { job })
            .map_err(|error| older(client.version(), error))?;
        let socket = client.stream;
        let mut tape = Self {
            input: BufReader::with_capacity(PIECE, socket.try_clone()?),
            socket,
        };
        match tape.next()? {
            FileFrame::Message(VolumeReply::Ready) => Ok(tape),
            _ => Err(unexpected()),
        }
    }

    /// Hands out what is in a volume.
    pub fn read(control: &Path, volume: &str, gzip: bool) -> io::Result<Self> {
        let volume = volume.to_owned();
        Self::begin(control, VolumeJob::Read { volume, gzip })
    }

    /// Makes a volume of a tar.
    pub fn make(control: &Path, new: NewVolume, gzip: bool) -> io::Result<Self> {
        Self::begin(control, VolumeJob::Make { new, gzip })
    }

    /// Makes a volume with all that is in another, `as_it_is` also when files change
    /// meanwhile.
    pub fn duplicate(
        control: &Path,
        volume: &str,
        new: NewVolume,
        as_it_is: bool,
    ) -> io::Result<Self> {
        let volume = volume.to_owned();
        let job = VolumeJob::Duplicate {
            volume,
            new,
            as_it_is,
        };
        Self::begin(control, job)
    }

    /// Gives it up from another thread.
    pub fn stopper(&self) -> io::Result<Stopper> {
        self.socket.try_clone().map(Stopper)
    }

    /// The next frame. An error message is an error.
    fn next(&mut self) -> io::Result<FileFrame<VolumeReply>> {
        match read_frame(&mut self.input)? {
            Some(FileFrame::Message(VolumeReply::Error { message })) => {
                Err(io::Error::other(message))
            }
            Some(frame) => Ok(frame),
            None => Err(io::Error::other("hideCore stopped before the end of it")),
        }
    }

    /// Goes on to the end: with each piece of the tar, or with how much is copied. Returns
    /// what changed while it was read.
    pub fn follow(
        mut self,
        mut piece: impl FnMut(&[u8]) -> io::Result<()>,
        mut at: impl FnMut(u64) -> io::Result<()>,
    ) -> io::Result<Option<String>> {
        loop {
            match self.next()? {
                FileFrame::Data(data) => piece(&data)?,
                FileFrame::Message(VolumeReply::At { bytes }) => at(bytes)?,
                FileFrame::Message(VolumeReply::Done { changed }) => return Ok(changed),
                FileFrame::Message(_) => return Err(unexpected()),
            }
        }
    }

    /// Sends the tar that `feed` writes. Only after an `Ok` is the volume made, and any other
    /// error of `feed` is that of the whole.
    pub fn fill(mut self, feed: impl FnOnce(&mut dyn Write) -> io::Result<()>) -> io::Result<()> {
        let is_over = AtomicBool::new(false);
        let socket = self.socket.try_clone()?;
        thread::scope(|scope| {
            // It may say before the end why it takes no more.
            let answer = scope.spawn(|| {
                let answer = match self.next() {
                    Ok(FileFrame::Message(VolumeReply::Done { .. })) => Ok(()),
                    Ok(_) => Err(unexpected()),
                    Err(error) => Err(error),
                };
                is_over.store(true, Ordering::SeqCst);
                answer
            });
            let mut input = Input {
                socket: &socket,
                is_over: &is_over,
                is_closed: false,
            };
            let fed = feed(&mut input).and_then(|()| {
                let mut frame = Vec::new();
                write_message(&mut frame, &VolumeRequest::End)?;
                input.socket.write_all(&frame)
            });
            let refused = is_over.load(Ordering::SeqCst) || input.is_closed;
            if fed.is_err() && !refused {
                let _ = socket.shutdown(std::net::Shutdown::Both);
            }
            let answer = answer.join().expect("only reads");
            // Why it was refused is in the answer.
            if refused { answer } else { fed.and(answer) }
        })
    }
}

/// What the agent is sent, for as long as it has not answered.
struct Input<'a> {
    socket: &'a Socket,
    is_over: &'a AtomicBool,
    /// It takes no more: why is what it says last.
    is_closed: bool,
}

impl Write for Input<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.is_over.load(Ordering::SeqCst) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let piece = &bytes[..bytes.len().min(PIECE)];
        let written = write_data(&mut self.socket, piece);
        self.is_closed |= written.is_err();
        written.map(|()| piece.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A daemon from before an update does not know these jobs, and hangs up.
fn older(version: &str, error: io::Error) -> io::Error {
    let ours = env!("CARGO_PKG_VERSION");
    if error.kind() != io::ErrorKind::UnexpectedEof || version == ours {
        return error;
    }
    io::Error::other(format!(
        "hideCore {version} is still running, and this is {ours}. Quit hideCore and open it \
         again: then the new one runs, and can do this"
    ))
}

fn unexpected() -> io::Error {
    io::Error::other("the guest answered something else")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_daemon_is_told_from_a_failure() {
        let hung_up = || io::Error::from(io::ErrorKind::UnexpectedEof);
        let said = older("0.4.1", hung_up()).to_string();
        assert!(
            said.starts_with("hideCore 0.4.1 is still running"),
            "{said}"
        );
        let ours = env!("CARGO_PKG_VERSION");
        assert_eq!(older(ours, hung_up()).kind(), hung_up().kind());
        let other = older("0.4.1", io::Error::other("no such volume"));
        assert_eq!(other.to_string(), "no such volume");
    }
}
