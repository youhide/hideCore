//! Docker's connections through an `ssh` that forwards no socket, as on Windows.
//!
//! Windows' `ssh` cannot listen on a socket or a pipe, only on a port of this computer, and a
//! port is open to every program and every user of it: whoever reaches this one is root on the
//! server. It shares no connections either. So hideCore listens itself, on a pipe that only
//! the user opens, and each connection to it gets an `ssh` of its own, on which Docker's own
//! `docker system dial-stdio` speaks to the engine.
//!
//! A login takes a while, so a few of them wait, ready to go, and one that carried an ordinary
//! question is used again. The first `ssh` of the connection carries nothing: it tells
//! whether the server is still there.

use std::collections::HashMap;
use std::io::{BufReader, Read, Write};
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::process::ChildStdin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use hidecore_platform::ipc::{BlockingListener, BlockingStream as Socket};

use super::program::{Ends, Program};
use super::tunnel::{LOOK, Trouble, Way, Wish, hear, reason};
use super::{Address, Stuck, word};
use crate::answer;

/// Runs over there.
const CARRY: &str = include_str!("carry-docker.sh");
/// How it is told to carry one more, after whatever the one before left in the line.
const NEXT: &str = "\nhidecore next ";
/// What comes before the word that ends a connection.
const MARK: u8 = 0xff;

/// How long one more login may take.
const LOGS_IN: Duration = Duration::from_secs(30);
/// How many log in at once. A server begins to turn some away at ten.
const AT_ONCE: usize = 4;
/// How many wait for the next connection, at least and at most.
const READY: usize = 2;
const KEPT: usize = 6;

/// Ends with this, and all that goes through it.
pub struct Lines {
    pool: Arc<Pool>,
    /// Also for those that log in.
    over: Arc<AtomicBool>,
}

struct Pool {
    /// The pipe or the socket of ours that stands for the engine's.
    path: PathBuf,
    now: Mutex<Now>,
    news: Condvar,
    /// One more, or why there is none.
    login: Box<dyn Fn() -> Result<Line, Trouble> + Send + Sync>,
}

#[derive(Default)]
struct Now {
    closed: bool,
    idle: Vec<Line>,
    /// How many connections wait for one.
    waiting: usize,
    /// How many log in.
    coming: usize,
    /// How often a login failed. Who waits then waits no more.
    failed: u64,
    /// Those that carry something, to end them.
    busy: HashMap<u64, Arc<Program>>,
    number: u64,
}

/// An `ssh` that waits to be told to carry a connection.
struct Line {
    program: Arc<Program>,
    input: ChildStdin,
    output: BufReader<std::process::ChildStdout>,
}

impl Lines {
    /// Listens at `path` for the engine at `socket` over there, once a second login worked as
    /// well. It must ask nothing: those that follow come when nobody waits for a question.
    pub fn open(
        path: &Path,
        way: &Way,
        address: &Address,
        socket: &str,
        wish: &dyn Fn() -> Wish,
    ) -> Result<Self, Trouble> {
        let script = format!("socket='{socket}'\n{CARRY}");
        let first = Line::open(way, address, &script, wish)?;
        let over = Arc::new(AtomicBool::new(false));
        let (way, address, is_over) = (way.clone(), address.clone(), over.clone());
        let pool = Arc::new(Pool {
            path: path.to_owned(),
            now: Mutex::new(Now {
                idle: vec![first],
                ..Now::default()
            }),
            news: Condvar::new(),
            login: Box::new(move || {
                Line::open(&way, &address, &script, &|| {
                    if is_over.load(Ordering::SeqCst) {
                        Wish::Ends(Trouble::Away(String::new()))
                    } else {
                        Wish::Goes
                    }
                })
            }),
        });
        let listener = BlockingListener::bind(path)?;
        let lines = Self {
            pool: pool.clone(),
            over,
        };
        thread::Builder::new()
            .name("lines".to_owned())
            .spawn(move || pool.listen(listener))?;
        lines.pool.provide(&mut lines.pool.now());
        Ok(lines)
    }
}

impl Drop for Lines {
    fn drop(&mut self) {
        self.over.store(true, Ordering::SeqCst);
        let (idle, busy) = {
            let mut now = self.pool.now();
            now.closed = true;
            (std::mem::take(&mut now.idle), std::mem::take(&mut now.busy))
        };
        self.pool.news.notify_all();
        // It waits for the next one.
        let _ = Socket::connect(&self.pool.path);
        for program in busy.into_values() {
            program.end();
        }
        drop(idle);
    }
}

impl Pool {
    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().expect("never poisoned")
    }

    fn listen(self: &Arc<Self>, mut listener: BlockingListener) {
        loop {
            let client = listener.accept();
            if self.now().closed {
                break;
            }
            match client {
                Ok(client) => {
                    let pool = self.clone();
                    // Without a thread it is hung up on.
                    let _ = thread::Builder::new()
                        .name("line".to_owned())
                        .spawn(move || pool.serve(client));
                }
                Err(_) => thread::sleep(LOOK),
            }
        }
        let _ = hidecore_platform::ipc::forget(&self.path);
    }

    /// Has as many log in as are missing.
    fn provide(self: &Arc<Self>, now: &mut Now) {
        while !now.closed
            && now.coming < AT_ONCE
            && now.idle.len() + now.coming < now.waiting + READY
        {
            now.coming += 1;
            let pool = self.clone();
            let begun = thread::Builder::new()
                .name("login".to_owned())
                .spawn(move || {
                    let line = (pool.login)();
                    let mut now = pool.now();
                    now.coming -= 1;
                    match line {
                        Ok(line) if !now.closed => now.idle.push(line),
                        Ok(_) => {}
                        // The next connection has it tried again.
                        Err(_) => now.failed += 1,
                    }
                    drop(now);
                    pool.news.notify_all();
                });
            if begun.is_err() {
                now.coming -= 1;
                now.failed += 1;
                return;
            }
        }
    }

    /// One that is there, or else the next. `None` if there will be none.
    fn take(self: &Arc<Self>) -> Option<Line> {
        let mut now = self.now();
        now.waiting += 1;
        let failed = now.failed;
        self.provide(&mut now);
        let line = loop {
            if let Some(line) = now.idle.pop() {
                // The server may have ended it while nobody looked.
                if line.program.has_ended() {
                    self.provide(&mut now);
                    continue;
                }
                break Some(line);
            }
            if now.closed || (now.failed != failed && now.coming == 0) {
                break None;
            }
            now = self.news.wait(now).expect("never poisoned");
        };
        now.waiting -= 1;
        if line.is_some() {
            self.provide(&mut now);
        }
        line
    }

    /// Keeps one for later, if there are not enough.
    fn give(&self, line: Line) {
        let mut now = self.now();
        if !now.closed && now.idle.len() < KEPT {
            now.idle.push(line);
            drop(now);
            self.news.notify_all();
        }
    }

    fn serve(self: &Arc<Self>, client: Socket) {
        let Some(line) = self.take() else {
            return;
        };
        let program = line.program.clone();
        let number = {
            let mut now = self.now();
            if now.closed {
                return;
            }
            now.number += 1;
            let number = now.number;
            now.busy.insert(number, program);
            number
        };
        let line = line.carry(client);
        self.now().busy.remove(&number);
        if let Some(line) = line {
            self.give(line);
        }
    }
}

impl Line {
    fn open(
        way: &Way,
        address: &Address,
        script: &str,
        wish: &dyn Fn() -> Wish,
    ) -> Result<Self, Trouble> {
        let mut ssh = way.login();
        // The first one was let in without a question. If this one has any, that is an error.
        ssh.env("SSH_ASKPASS_REQUIRE", "never")
            .env_remove("SSH_ASKPASS")
            .args(["-o", "BatchMode=yes"])
            .args(address.arguments())
            .arg("sh");
        let (program, ends) = Program::start(&mut ssh)?;
        let Ends {
            mut input,
            output,
            errors,
        } = ends;
        let program = Arc::new(program);
        let said = Arc::new(Mutex::new(Vec::new()));
        let hears = {
            let said = said.clone();
            thread::spawn(move || hear(errors, &said))
        };
        let _ = input.write_all(script.as_bytes());
        // A read has no limit of its own here, so it gets a thread.
        let (tell, told) = mpsc::channel();
        thread::spawn(move || {
            let mut output = BufReader::new(output);
            let mut found = None;
            // A login may say something first, and the lines have an end.
            for line in answer::lines(&mut output).map_while(Result::ok) {
                match line.as_slice() {
                    b"hidecore ready" => found = Some(true),
                    b"hidecore without" => found = Some(false),
                    _ => continue,
                }
                break;
            }
            let _ = tell.send(found.map(|has| (has, output)));
        });
        let until = Instant::now() + LOGS_IN;
        let found = loop {
            match told.recv_timeout(LOOK) {
                Ok(found) => break found,
                Err(RecvTimeoutError::Disconnected) => break None,
                Err(RecvTimeoutError::Timeout) => {
                    if let Wish::Ends(trouble) = wish() {
                        return Err(trouble);
                    }
                    if Instant::now() > until {
                        let why = "One more login took too long.".to_owned();
                        return Err(Trouble::Away(why));
                    }
                }
            }
        };
        match found {
            Some((true, output)) => Ok(Self {
                program,
                input,
                output,
            }),
            Some((false, _)) => Err(Trouble::Stuck(Stuck::NoCommand)),
            None => {
                // All of what it said, for the reason.
                program.end();
                let _ = hears.join();
                let said = said.lock().expect("never poisoned");
                Err(reason(&String::from_utf8_lossy(&said)))
            }
        }
    }

    /// Carries one connection to its end. It comes back if it can carry another.
    fn carry(self, client: Socket) -> Option<Self> {
        let Self {
            program,
            mut input,
            mut output,
        } = self;
        let end = word().ok()?;
        input.write_all(format!("{NEXT}{end}\n").as_bytes()).ok()?;
        let over = Arc::new(AtomicBool::new(false));
        let up = {
            let (client, over) = (client.try_clone().ok()?, over.clone());
            thread::Builder::new()
                .name("line up".to_owned())
                .spawn(move || send(client, input, &over))
                .ok()?
        };
        let mut client = client;
        let is_whole = receive(&mut output, &mut client, end.as_bytes());
        if is_whole {
            over.store(true, Ordering::SeqCst);
        } else {
            // It ended in the middle, or nobody listens to it any more.
            program.end();
        }
        let _ = client.shutdown(Shutdown::Both);
        let input = up.join().ok().flatten().filter(|_| is_whole)?;
        Some(Self {
            program,
            input,
            output,
        })
    }
}

/// What the client says, for the engine. Returns the way there if nothing of it can still be
/// on it: a question without a body was read to its end before the answer came.
fn send(mut client: Socket, mut input: ChildStdin, over: &AtomicBool) -> Option<ChildStdin> {
    let mut piece = vec![0; 32 * 1024];
    let mut is_question = None;
    loop {
        match client.read(&mut piece) {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                if over.load(Ordering::SeqCst) {
                    return None;
                }
                let piece = &piece[..read];
                is_question.get_or_insert_with(|| piece.starts_with(b"GET "));
                if input.write_all(piece).and_then(|()| input.flush()).is_err() {
                    return None;
                }
            }
        }
    }
    // Without that, the end of this one tells the far side that the client said all.
    (over.load(Ordering::SeqCst) && is_question == Some(true)).then_some(input)
}

/// What the engine says, for the client, until the word that ends it. False if that did not
/// come.
fn receive(from: &mut impl Read, to: &mut impl Write, end: &[u8]) -> bool {
    let mut piece = vec![0; 32 * 1024];
    // What may be the beginning of the end.
    let mut held = Vec::new();
    loop {
        let read = match from.read(&mut piece) {
            Ok(0) | Err(_) => return false,
            Ok(read) => read,
        };
        held.extend_from_slice(&piece[..read]);
        let (say, is_end) = before_the_end(&held, end);
        if to.write_all(&held[..say]).is_err() {
            return false;
        }
        if is_end {
            return true;
        }
        held.drain(..say);
    }
}

/// How much of `said` is certainly not the end, and whether the end comes after that.
fn before_the_end(said: &[u8], end: &[u8]) -> (usize, bool) {
    let mut from = 0;
    while let Some(at) = said[from..].iter().position(|byte| *byte == MARK) {
        let after = &said[from + at + 1..];
        let known = after.len().min(end.len());
        if after[..known] == end[..known] {
            return (from + at, known == end.len());
        }
        from += at + 1;
    }
    (said.len(), false)
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;

    /// Git on Windows changes them unless told not to, and no shell reads the script then.
    #[test]
    fn the_script_has_the_line_ends_of_linux() {
        assert!(!CARRY.contains('\r'));
    }

    /// Gives what it has in pieces of `size`.
    struct Pieces<'a>(&'a [u8], usize);

    impl Read for Pieces<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let len = self.1.min(self.0.len()).min(buffer.len());
            buffer[..len].copy_from_slice(&self.0[..len]);
            self.0 = &self.0[len..];
            Ok(len)
        }
    }

    #[test]
    fn the_end_is_found_however_it_comes() {
        let end = b"0123456789abcdef";
        let mut said = b"HTTP/1.1 200 OK\r\n\r\n\xff\xff01234567\xff0123456789abcdee".to_vec();
        let answer = said.clone();
        said.push(MARK);
        said.extend_from_slice(end);
        for size in 1..said.len() + 1 {
            let mut got = Vec::new();
            assert!(receive(&mut Pieces(&said, size), &mut got, end), "{size}");
            assert_eq!(got, answer, "{size}");
        }
        // One that breaks off is not whole, and what came of it is there.
        let mut got = Vec::new();
        assert!(!receive(&mut Pieces(&answer, 7), &mut got, end));
        assert_eq!(got, answer);
    }

    #[test]
    fn nothing_waits_that_is_not_the_end() {
        // Such as a line of a log, whose next one may take a day.
        for said in [&b"a line 0123\n"[..], b"\xff\xfe", b"\xff0123x"] {
            assert_eq!(before_the_end(said, b"0123456789abcdef").0, said.len());
        }
        assert_eq!(
            before_the_end(b"line\xff0123", b"0123456789abcdef"),
            (4, false)
        );
    }
}
