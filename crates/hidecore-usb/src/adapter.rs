//! The adapter at work: between the stream to Linux and the port.

use std::collections::VecDeque;
use std::future::pending;
use std::io;
use std::sync::mpsc as jobs;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf, split};
use tokio::sync::mpsc;

use crate::device::{self, BYTES, NOTES, Reply};
use crate::wire::{self, Command, Commands, REFUSED, Submit, wrong};
use crate::{HELD, Identity, Port, Settings};

/// The most commands that wait at once. Linux has 33 there.
const WAITING: usize = 128;

/// The most that is read from the port at once.
const PIECE: usize = 4096;

/// Is the device `who` for the Linux at the other end of `stream`, until that lets go of it.
/// An error is the port's, or Linux said what it never says. Dropped, the device is gone, and the
/// port closed.
pub async fn serve<S, P>(stream: S, who: &Identity, port: P) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
    P: Port,
{
    let (mut from, mut to) = split(stream);
    let (jobs, given) = jobs::channel();
    let (tell, mut news) = mpsc::unbounded_channel();
    // It ends with the way to it, after what it does then.
    tokio::task::spawn_blocking(move || work(port, &given, &tell));
    let mut commands = Commands::default();
    let mut adapter = Adapter {
        who,
        jobs,
        settings: Settings::default(),
        says: Vec::new(),
        notes: Vec::new(),
        reads: VecDeque::new(),
        writes: VecDeque::new(),
        written: 0,
        asked: Vec::new(),
        numbers: None,
        early: Vec::new(),
        opening: false,
        line: None,
    };
    let mut piece = vec![0; PIECE];
    loop {
        let room = adapter.room().min(PIECE);
        let (reader, writer) = match &mut adapter.line {
            Some((reader, writer)) => (Some(reader), Some(writer)),
            None => (None, None),
        };
        let next = adapter.writes.front();
        tokio::select! {
            command = commands.next(&mut from) => match command? {
                Some(command) => adapter.heed(command)?,
                None => return Ok(()),
            },
            wrote = to.write(&adapter.says), if !adapter.says.is_empty() => {
                match wrote? {
                    0 => return Err(io::ErrorKind::WriteZero.into()),
                    wrote => drop(adapter.says.drain(..wrote)),
                }
            }
            Some(done) = news.recv() => adapter.done(done)?,
            read = read(reader, &mut piece[..room]), if room > 0 => match read? {
                0 => return Err(gone()),
                read => adapter.pass_on(&piece[..read]),
            },
            wrote = write(writer, next, adapter.written), if next.is_some() => match wrote? {
                0 => return Err(gone()),
                wrote => adapter.wrote(wrote),
            },
        }
        if adapter.says.len() > HELD {
            return Err(io::Error::other("Linux does not take what it asked for"));
        }
    }
}

fn gone() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the port is gone")
}

async fn read<L: AsyncRead>(line: Option<&mut ReadHalf<L>>, to: &mut [u8]) -> io::Result<usize> {
    match line {
        Some(line) => line.read(to).await,
        None => pending().await,
    }
}

async fn write<L: AsyncWrite>(
    line: Option<&mut WriteHalf<L>>,
    next: Option<&Write>,
    from: usize,
) -> io::Result<usize> {
    match (line, next) {
        (Some(line), Some(next)) => line.write(&next.bytes[from..]).await,
        _ => pending().await,
    }
}

/// What the port has to do.
enum Job {
    Open,
    Close,
    /// With the number of the command that wanted it.
    Set(u32, Settings),
    Hold(u32, bool),
}

/// What came of it.
enum Done<L> {
    Opened(io::Result<L>),
    Asked(u32, bool),
}

/// The port's own thread.
fn work<P: Port>(
    mut port: P,
    given: &jobs::Receiver<Job>,
    tell: &mpsc::UnboundedSender<Done<P::Line>>,
) {
    let mut settings = Settings::default();
    let mut is_open = false;
    for job in given {
        let done = match job {
            Job::Open => {
                let line = port.open(&settings);
                is_open = line.is_ok();
                Done::Opened(line)
            }
            Job::Close => {
                is_open = false;
                port.close();
                continue;
            }
            Job::Set(number, new) => {
                let changed = std::mem::replace(&mut settings, new) != new;
                let fine = !(is_open && changed) || port.set(&new).is_ok();
                Done::Asked(number, fine)
            }
            Job::Hold(number, down) => Done::Asked(number, is_open && port.hold(down).is_ok()),
        };
        if tell.send(done).is_err() {
            return;
        }
    }
}

/// Whether Linux gave `one` its number after `other`. The numbers begin anew at their end.
fn is_after(one: u32, other: u32) -> bool {
    one.wrapping_sub(other) as i32 > 0
}

struct Write {
    number: u32,
    bytes: Vec<u8>,
}

struct Adapter<'a, L> {
    who: &'a Identity,
    jobs: jobs::Sender<Job>,
    settings: Settings,
    /// What Linux has not taken yet.
    says: Vec<u8>,
    /// The commands that wait to hear of a change. While there is one, a program has the port open:
    /// the driver asks as it opens it, and takes that back as it closes it. The lines do not tell,
    /// as programs lower them with the port open.
    notes: Vec<u32>,
    /// Those that wait for bytes, with how many.
    reads: VecDeque<(u32, usize)>,
    /// Those that brought some, and how many of the first the port has.
    writes: VecDeque<Write>,
    written: usize,
    /// Those that the port's thread has, with how many bytes each brought.
    asked: Vec<(u32, usize)>,
    /// The numbers of the first and the last command that was no taking back.
    numbers: Option<(u32, u32)>,
    /// The commands that were taken back before they came, with the number of what did that.
    early: Vec<(u32, u32)>,
    /// The thread opens the port.
    opening: bool,
    line: Option<(ReadHalf<L>, WriteHalf<L>)>,
}

impl<L: AsyncRead + AsyncWrite> Adapter<'_, L> {
    fn heed(&mut self, command: Command) -> io::Result<()> {
        let submit = match command {
            Command::Submit(submit) => submit,
            Command::Unlink { number, of } => {
                // One that the device before this one was given, in the same place. Linux waits for
                // this answer before it looks at a new device.
                let is_mine = |(first, _)| !is_after(first, of);
                if !self.numbers.is_some_and(is_mine) {
                    wire::unlinked(&mut self.says, number, true);
                    return Ok(());
                }
                // Linux numbers commands in the order in which it sends them. But it sends those that
                // take back from a queue of their own, which may be ahead. An answer now would
                // have it forget the command, and then the answer to that would have it drop the
                // device: both wait until the command is there.
                if self.numbers.is_some_and(|(_, last)| is_after(of, last)) {
                    self.early.push((of, number));
                    return self.check_waiting();
                }
                let in_time = self.take_back(of);
                wire::unlinked(&mut self.says, number, in_time);
                return Ok(());
            }
        };
        let Submit { number, wants, .. } = submit;
        self.numbers = Some((self.numbers.map_or(number, |(first, _)| first), number));
        if let Some(at) = self.early.iter().position(|(of, _)| *of == number) {
            let (_, by) = self.early.swap_remove(at);
            wire::unlinked(&mut self.says, by, true);
            return Ok(());
        }
        match (submit.endpoint, wants) {
            (0, _) => self.control(&submit),
            (NOTES, Some(_)) => {
                self.notes.push(number);
                if self.line.is_none() && !self.opening {
                    self.opening = true;
                    self.tell(Job::Open);
                }
            }
            (BYTES, Some(0)) => wire::submitted(&mut self.says, number, 0, 0, &[]),
            (BYTES, Some(len)) => self.reads.push_back((number, len)),
            (BYTES, None) if submit.data.is_empty() => {
                wire::submitted(&mut self.says, number, 0, 0, &[]);
            }
            (BYTES, None) => self.writes.push_back(Write {
                number,
                bytes: submit.data,
            }),
            (other, _) => return Err(wrong(format!("something for the endpoint {other}"))),
        }
        self.check_waiting()?;
        let held: usize = self.writes.iter().map(|write| write.bytes.len()).sum();
        if held > HELD {
            return Err(wrong(format!("{held} bytes at once")));
        }
        Ok(())
    }

    fn check_waiting(&self) -> io::Result<()> {
        let bytes = self.reads.len() + self.writes.len();
        let waiting = self.notes.len() + bytes + self.asked.len() + self.early.len();
        if waiting > WAITING {
            return Err(wrong(format!("{waiting} commands at once")));
        }
        Ok(())
    }

    fn control(&mut self, submit: &Submit) {
        let number = submit.number;
        match device::reply(submit.setup, &submit.data, self.who, self.settings) {
            Reply::Say(mut bytes) => {
                let asked = u16::from_le_bytes([submit.setup[6], submit.setup[7]]);
                bytes.truncate(submit.wants.unwrap_or(0).min(asked.into()));
                wire::submitted(&mut self.says, number, 0, bytes.len(), &bytes);
            }
            Reply::Fine => wire::submitted(&mut self.says, number, 0, submit.data.len(), &[]),
            Reply::Set(settings) => {
                self.settings = settings;
                self.asked.push((number, submit.data.len()));
                self.tell(Job::Set(number, settings));
            }
            Reply::Hold(down) => {
                self.asked.push((number, submit.data.len()));
                self.tell(Job::Hold(number, down));
            }
            Reply::Refuse => wire::submitted(&mut self.says, number, REFUSED, 0, &[]),
        }
    }

    fn tell(&self, job: Job) {
        // It is there as long as this is, unless it panicked. Then nothing comes back.
        let _ = self.jobs.send(job);
    }

    /// Before the port may be opened again, its line is let go.
    fn close(&mut self) {
        if self.line.take().is_some() || !self.opening {
            self.tell(Job::Close);
        }
    }

    /// Forgets the command `of`, if it was not answered yet.
    fn take_back(&mut self, of: u32) -> bool {
        if let Some(at) = self.notes.iter().position(|number| *number == of) {
            self.notes.swap_remove(at);
            if self.notes.is_empty() {
                // Not what waits: the driver has waited for that, or gave it up.
                self.close();
            }
            return true;
        }
        if let Some(at) = self.reads.iter().position(|(number, _)| *number == of) {
            self.reads.remove(at);
            return true;
        }
        if let Some(at) = self.writes.iter().position(|write| write.number == of) {
            self.writes.remove(at);
            if at == 0 {
                self.written = 0;
            }
            return true;
        }
        if let Some(at) = self.asked.iter().position(|(number, _)| *number == of) {
            self.asked.swap_remove(at);
            return true;
        }
        false
    }

    fn done(&mut self, done: Done<L>) -> io::Result<()> {
        match done {
            Done::Opened(line) => {
                self.opening = false;
                if self.notes.is_empty() {
                    // It was closed meanwhile.
                    drop(line);
                    self.close();
                } else {
                    self.line = Some(split(line?));
                }
            }
            Done::Asked(number, fine) => {
                if let Some(at) = self.asked.iter().position(|one| one.0 == number) {
                    let (_, len) = self.asked.swap_remove(at);
                    let (status, len) = if fine { (0, len) } else { (REFUSED, 0) };
                    wire::submitted(&mut self.says, number, status, len, &[]);
                }
            }
        }
        Ok(())
    }

    /// How much Linux waits for with its first read. Nothing while it takes nothing.
    fn room(&self) -> usize {
        match self.reads.front() {
            Some((_, len)) if self.says.len() < HELD / 2 => *len,
            _ => 0,
        }
    }

    fn pass_on(&mut self, bytes: &[u8]) {
        if let Some((number, _)) = self.reads.pop_front() {
            wire::submitted(&mut self.says, number, 0, bytes.len(), bytes);
        }
    }

    fn wrote(&mut self, len: usize) {
        self.written += len;
        if let Some(write) = self
            .writes
            .pop_front_if(|write| write.bytes.len() <= self.written)
        {
            self.written = 0;
            wire::submitted(&mut self.says, write.number, 0, write.bytes.len(), &[]);
        }
    }
}
