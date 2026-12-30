//! `systemd-creds --user`, which encrypts with a key that only root reads or the security
//! chip has. What it encrypts goes in and comes out by pipes only, never as an argument.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// The first that has `--user`.
const FIRST: u32 = 256;
/// The name that is put into what is encrypted, and checked when it is taken out.
const NAME: &str = "--name=hidecore-computers";
/// Far more than a key takes.
const LIMIT: usize = 64 * 1024;

pub(super) struct Creds {
    /// `None` where there is no such program.
    program: Option<PathBuf>,
    /// Before all other arguments, for a test whose program is a script.
    first: Vec<OsString>,
    patience: Duration,
}

impl Creds {
    pub fn of_this_computer() -> Self {
        let usual = PathBuf::from("/usr/bin/systemd-creds");
        let program = if usual.is_file() {
            Some(usual)
        } else {
            std::env::var_os("PATH").and_then(|path| {
                std::env::split_paths(&path)
                    .filter(|folder| folder.is_absolute())
                    .map(|folder| folder.join("systemd-creds"))
                    .find(|program| program.is_file())
            })
        };
        Self {
            program,
            first: Vec::new(),
            patience: Duration::from_secs(5),
        }
    }

    #[cfg(test)]
    pub fn of(program: Option<PathBuf>, first: Vec<OsString>, patience: Duration) -> Self {
        Self {
            program,
            first,
            patience,
        }
    }

    /// Whether it is there and new enough. One that is there and says neither is an error.
    pub fn usable(&self) -> io::Result<bool> {
        if self.program.is_none() {
            return Ok(false);
        }
        let said = self.run(&["--version"], &[])?;
        let said = String::from_utf8_lossy(&said);
        let version = said.split_whitespace().nth(1).and_then(|word| {
            let digits = word.split(|c: char| !c.is_ascii_digit()).next()?;
            digits.parse::<u32>().ok()
        });
        match version {
            Some(version) => Ok(version >= FIRST),
            None => Err(io::Error::other("systemd-creds does not say its version.")),
        }
    }

    pub fn encrypt(&self, plain: &[u8]) -> io::Result<Vec<u8>> {
        self.run(&["encrypt", "--user", NAME, "-", "-"], plain)
    }

    pub fn decrypt(&self, sealed: &[u8]) -> io::Result<Vec<u8>> {
        self.run(&["decrypt", "--user", NAME, "-", "-"], sealed)
    }

    /// Runs it, and kills it when it takes too long or says too much.
    fn run(&self, args: &[&str], input: &[u8]) -> io::Result<Vec<u8>> {
        let program = self.program.as_ref();
        let program = program.ok_or_else(|| io::Error::other("There is no systemd-creds."))?;
        let end = Instant::now() + self.patience;
        let mut child = Command::new(program)
            .args(&self.first)
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (stdin, stdout, stderr) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take());
        // Each pipe has a thread, or one that is full holds up the others. None is waited
        // for without a limit: a program that it started may keep a pipe open.
        let input = input.to_vec();
        thread::spawn(move || {
            // One that does not read it says why by how it ends.
            let _ = stdin.map(|mut to| to.write_all(&input));
        });
        let out = collect(stdout, LIMIT);
        let errors = collect(stderr, LIMIT);
        let result = (|| {
            let late = || io::Error::new(io::ErrorKind::TimedOut, "systemd-creds did not answer.");
            let left = || end.saturating_duration_since(Instant::now());
            let out = out.recv_timeout(left()).map_err(|_| late())??;
            if out.len() > LIMIT {
                return Err(io::Error::other("systemd-creds said far too much."));
            }
            let status = loop {
                if let Some(status) = child.try_wait()? {
                    break status;
                }
                if left().is_zero() {
                    return Err(late());
                }
                thread::sleep(Duration::from_millis(5));
            };
            if status.success() {
                return Ok(out);
            }
            // Only the errors: the output may have the key.
            let errors = errors.recv_timeout(left()).ok().and_then(Result::ok);
            let errors = String::from_utf8_lossy(&errors.unwrap_or_default()).into_owned();
            let line = errors.lines().next().unwrap_or("it gave no reason");
            let line: String = line.chars().filter(|c| !c.is_control()).take(200).collect();
            Err(io::Error::other(format!("systemd-creds failed: {line}")))
        })();
        if result.is_err() {
            // It may have ended by itself by now.
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    }
}

/// Reads up to one byte more than `limit`, so that too much is seen.
fn collect(
    from: Option<impl Read + Send + 'static>,
    limit: usize,
) -> mpsc::Receiver<io::Result<Vec<u8>>> {
    let (done, all) = mpsc::channel();
    thread::spawn(move || {
        let mut read = Vec::new();
        let result = match from {
            Some(from) => from.take(limit as u64 + 1).read_to_end(&mut read),
            None => Ok(0),
        };
        let _ = done.send(result.map(|_| read));
    });
    all
}
