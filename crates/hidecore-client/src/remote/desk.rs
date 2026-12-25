//! Where the questions of one `ssh` come in, while it logs in.
//!
//! `ssh` runs a program for each question, with the question as its argument, and reads the
//! answer from it. That program is this one once more: [`help`]. It hands the question to
//! the hideCore that started the `ssh`, through a socket in the folder of the connection,
//! which only the user can open, and with a word that only this `ssh` was given.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use hidecore_platform::ipc::{self, BlockingListener, BlockingStream};
use zeroize::Zeroizing;

use super::question::{About, Answer, LONGEST};
use super::word;

/// What the program is told in its environment: that it is for this, and whom to ask.
const ASKS: &str = "HIDECORE_ASKS";
const WORD: &str = "HIDECORE_ASKS_WORD";
/// What `ssh` tells it of the kind of question.
const HINT: &str = "SSH_ASKPASS_PROMPT";

/// The longest that is read of a question.
const MOST: u64 = 16 * 1024;
/// How long whoever calls may take to say what they want.
const SAYS: Duration = Duration::from_secs(5);
/// How long it takes to see whether who asks is still there.
const THERE: Duration = Duration::from_millis(1);
/// Before an answer, so that an empty one is one.
const ANSWERED: u8 = b'+';

/// Closed when dropped. Who still asks then gets no answer.
pub struct Desk {
    path: PathBuf,
    word: String,
    closed: Arc<AtomicBool>,
}

impl Desk {
    /// `ask` gets each question, and whether who asks is still there. Without an answer from
    /// it, `ssh` goes on as if there was none to give.
    pub fn open(
        path: &Path,
        ask: impl Fn(About, &dyn Fn() -> bool) -> Option<Answer> + Send + 'static,
    ) -> io::Result<Self> {
        let mut listener = BlockingListener::bind(path)?;
        let desk = Self {
            path: path.to_owned(),
            word: word()?,
            closed: Arc::default(),
        };
        let (word, closed) = (desk.word.clone(), desk.closed.clone());
        thread::Builder::new()
            .name("questions".to_owned())
            .spawn(move || {
                loop {
                    let client = listener.accept();
                    if closed.load(Ordering::SeqCst) {
                        return;
                    }
                    if client.is_err() {
                        thread::sleep(THERE);
                    }
                    // Who does not say what they want gets no answer, and has hung up.
                    let _ = client.and_then(|client| serve(client, &word, &closed, &ask));
                }
            })?;
        Ok(desk)
    }

    /// Has `ssh` ask here. It hands that on to an `ssh` for a computer on the way.
    pub fn serve(&self, ssh: &mut Command, helper: &Path) {
        ssh.env("SSH_ASKPASS", helper)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env(ASKS, &self.path)
            .env(WORD, &self.word);
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        // It waits for the next one.
        let _ = BlockingStream::connect(&self.path);
        let _ = ipc::forget(&self.path);
    }
}

fn serve(
    client: BlockingStream,
    word: &str,
    closed: &AtomicBool,
    ask: &impl Fn(About, &dyn Fn() -> bool) -> Option<Answer>,
) -> io::Result<()> {
    client.set_read_timeout(Some(SAYS))?;
    let mut said = Vec::new();
    let mut byte = [0];
    let mut reader = io::BufReader::new((&client).take(MOST));
    // To the end that it marks: the connection stays, and tells whether who asks does.
    while reader.read(&mut byte)? == 1 && byte != [0] {
        said.push(byte[0]);
    }
    let said = String::from_utf8_lossy(&said);
    let mut parts = said.splitn(3, '\n');
    let mut part = || parts.next().unwrap_or_default();
    if part() != word {
        return Err(io::Error::other("somebody else called"));
    }
    let hint = part();
    let Some(about) = About::read(part(), hint) else {
        return Ok(());
    };
    client.set_read_timeout(Some(THERE))?;
    let there = || {
        let ended = !matches!((&client).read(&mut [0]), Err(error)
            if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut));
        !ended && !closed.load(Ordering::SeqCst)
    };
    if let Some(answer) = ask(about, &there) {
        client.set_write_timeout(Some(SAYS))?;
        (&client).write_all(&[ANSWERED])?;
        (&client).write_all(answer.bytes())?;
    }
    Ok(())
}

/// Ends this program if it was `ssh` that started it, to ask something. Every program that
/// keeps a [`Remote`](super::Remote) calls this before anything else.
pub fn help() {
    if let Some(path) = std::env::var_os(ASKS) {
        let word = std::env::var_os(WORD).unwrap_or_default();
        let hint = std::env::var_os(HINT).unwrap_or_default();
        let question = std::env::args_os().nth(1).unwrap_or_default();
        // Without an answer, `ssh` has to be told so.
        let asked = asks(Path::new(&path), [word, hint, question].map(bytes));
        std::process::exit(i32::from(asked.is_err()));
    }
}

fn bytes(text: OsString) -> Vec<u8> {
    #[cfg(unix)]
    return std::os::unix::ffi::OsStringExt::into_vec(text);
    #[cfg(windows)]
    text.to_string_lossy().into_owned().into_bytes()
}

fn asks(path: &Path, parts: [Vec<u8>; 3]) -> io::Result<()> {
    // Nobody else can have put a socket there. Whose a pipe is is looked at as it is opened.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let folder = std::fs::metadata(path.parent().unwrap_or(path))?;
        let ours = rustix::process::geteuid().as_raw();
        if folder.uid() != ours || folder.mode() & 0o077 != 0 {
            return Err(io::Error::other("it is not only the user's"));
        }
    }
    let mut app = BlockingStream::connect(path)?;
    let mut question = parts.join(&b'\n');
    question.push(0);
    app.write_all(&question)?;
    // It never grows, so there is one copy, which is wiped.
    let mut answer = Zeroizing::new([0; LONGEST + 2]);
    let mut length = 0;
    while length < answer.len() - 1 {
        match app.read(&mut answer[length..=LONGEST])? {
            0 => break,
            read => length += read,
        }
    }
    if length == 0 || answer[0] != ANSWERED {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    answer[length] = b'\n';
    // Rust's own output keeps what goes through it.
    let output = io::stdout();
    #[cfg(unix)]
    let output = std::os::fd::AsFd::as_fd(&output).try_clone_to_owned()?;
    #[cfg(windows)]
    let output = std::os::windows::io::AsHandle::as_handle(&output).try_clone_to_owned()?;
    File::from(output).write_all(&answer[1..=length])
}
