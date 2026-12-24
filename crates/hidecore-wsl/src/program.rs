//! `wsl.exe` itself: running it, and whether it will do.

use std::ffi::{OsStr, OsString};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// For what only asks.
pub(crate) const SOON: Duration = Duration::from_secs(30);

/// The oldest kernel that will do: from this one on, each user namespace has programs of
/// other processors for itself (ADR 0014).
const KERNEL: (u32, u32) = (6, 7);

/// What `wsl.exe --status` ends with where WSL is not installed. Its words are in the
/// user's language.
const NOT_INSTALLED: i32 = 50;

/// Says in which folder the distribution of a name has its disk, if there is one.
pub type Folders = dyn Fn(&str) -> io::Result<Option<PathBuf>> + Send + Sync;

/// The `wsl.exe` of this computer.
#[derive(Clone)]
pub struct Wsl {
    program: PathBuf,
    before: Vec<OsString>,
    /// `wsl.exe` does not tell this.
    folders: Arc<Folders>,
}

/// How a run of it ended.
pub(crate) struct Ended {
    pub code: Option<i32>,
    pub out: String,
    /// What it complained of, wherever it did.
    pub said: String,
}

impl Ended {
    pub fn worked(&self) -> bool {
        self.code == Some(0)
    }
}

impl Wsl {
    /// Windows' own, and none that lies on the `PATH` before it.
    pub fn of_this_computer() -> Self {
        let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let program = PathBuf::from(system).join("System32").join("wsl.exe");
        Self::new(program, Vec::new(), Arc::new(registered))
    }

    /// Another program in its place, with these arguments before all others, and what says
    /// where a distribution is.
    pub fn new(program: PathBuf, before: Vec<OsString>, folders: Arc<Folders>) -> Self {
        Self {
            program,
            before,
            folders,
        }
    }

    pub(crate) fn folder_of(&self, name: &str) -> io::Result<Option<PathBuf>> {
        (self.folders)(name)
    }

    pub(crate) fn command<S: AsRef<OsStr>>(&self, args: impl IntoIterator<Item = S>) -> Command {
        let mut command = Command::new(&self.program);
        // Without this it writes UTF-16.
        command.env("WSL_UTF8", "1").args(&self.before).args(args);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            /// No window for a program of the console: `CREATE_NO_WINDOW`.
            const NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(NO_WINDOW);
        }
        command
    }

    /// Runs it to its end, which has to come within `limit`. `feed` writes its input.
    pub(crate) fn run<S: AsRef<OsStr>>(
        &self,
        args: impl IntoIterator<Item = S>,
        limit: Duration,
        feed: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<Ended> {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| self.missing(error))?;
        let out = read(child.stdout.take().expect("piped"));
        let said = read(child.stderr.take().expect("piped"));
        let fed = feed(&mut child.stdin.take().expect("piped"));
        let code = end(&mut child, limit)?;
        let (out, mut said) = (text(out), text(said));
        if said.is_empty() && code != Some(0) {
            said.clone_from(&out);
        }
        match fed {
            // It ended before it had read all, and says why itself.
            Err(error) if code == Some(0) => Err(error),
            _ => Ok(Ended { code, out, said }),
        }
    }

    /// Runs it, and hands on each line that it says as it says it. It is ended when `each` does
    /// not want more, which is `None`, or when nothing came for as long as `quiet`.
    pub(crate) fn follow<S: AsRef<OsStr>>(
        &self,
        args: impl IntoIterator<Item = S>,
        quiet: Duration,
        each: &mut dyn FnMut(&str) -> bool,
    ) -> io::Result<Option<Ended>> {
        let mut child = self
            .command(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| self.missing(error))?;
        let out = BufReader::new(child.stdout.take().expect("piped"));
        let said = read(child.stderr.take().expect("piped"));
        let (line, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for next in out.lines().map_while(Result::ok) {
                if line.send(next).is_err() {
                    break;
                }
            }
        });
        loop {
            match lines.recv_timeout(quiet) {
                Ok(line) if each(&line) => {}
                Ok(_) => {
                    child.kill()?;
                    child.wait()?;
                    return Ok(None);
                }
                // It has ended, or `end` ends it.
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    child.kill()?;
                    child.wait()?;
                    return Err(silent(quiet));
                }
            }
        }
        let code = end(&mut child, SOON)?;
        Ok(Some(Ended {
            code,
            out: String::new(),
            said: text(said),
        }))
    }

    pub(crate) fn ask(&self, args: &[&str]) -> io::Result<Ended> {
        self.run(args, SOON, |_| Ok(()))
    }

    fn missing(&self, error: io::Error) -> io::Error {
        match error.kind() {
            io::ErrorKind::NotFound => io::Error::other(NO_WSL),
            _ => io::Error::new(error.kind(), format!("{}: {error}", self.program.display())),
        }
    }

    /// Whether this computer's WSL will do, and what helps if not.
    pub fn check(&self) -> io::Result<()> {
        let version = self.ask(&["--version"])?;
        if !version.worked() {
            let status = self.ask(&["--status"])?;
            return Err(io::Error::other(if status.code == Some(NOT_INSTALLED) {
                NO_WSL
            } else {
                OLD_WSL
            }));
        }
        // The first line has WSL's version and the second its kernel's.
        let kernel = version.out.lines().nth(1).and_then(numbers);
        match kernel {
            Some(kernel) if kernel < KERNEL => Err(io::Error::other(OLD_WSL)),
            // One that is not understood is not known to be old.
            _ => Ok(()),
        }
    }

    /// The distributions of this user.
    pub(crate) fn distributions(&self) -> io::Result<Vec<String>> {
        self.list(&["--list", "--quiet"])
    }

    /// The names that a way of listing them gives.
    pub(crate) fn list(&self, args: &[&str]) -> io::Result<Vec<String>> {
        let list = self.ask(args)?;
        // It fails if there is none, too.
        if !list.worked() {
            return Ok(Vec::new());
        }
        let names = list.out.lines().map(str::trim);
        Ok(names
            .filter(|name| !name.is_empty())
            .map(String::from)
            .collect())
    }
}

/// What WSL has written down of the user's distributions, each in a key of its own.
#[cfg(windows)]
fn registered(name: &str) -> io::Result<Option<PathBuf>> {
    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";
    let Ok(all) = windows_registry::CURRENT_USER.open(KEY) else {
        return Ok(None);
    };
    for id in all.keys().map_err(io::Error::from)? {
        let Ok(one) = all.open(&id) else { continue };
        // As WSL compares them.
        let is_it = one
            .get_string("DistributionName")
            .is_ok_and(|its| its.eq_ignore_ascii_case(name));
        if is_it {
            let folder = one.get_string("BasePath").map_err(io::Error::from)?;
            return Ok(Some(PathBuf::from(folder)));
        }
    }
    Ok(None)
}

#[cfg(not(windows))]
fn registered(_: &str) -> io::Result<Option<PathBuf>> {
    Ok(None)
}

const NO_WSL: &str = "hideCore needs the Windows Subsystem for Linux. In a terminal with the \
     rights of an administrator: wsl --install --no-distribution. Then restart the computer";
const OLD_WSL: &str = "this computer's WSL is too old for hideCore. In a terminal: wsl --update";

/// The first two parts of the version in a line such as `Kernel version: 6.18.58.1-1`.
/// What is before it is in the user's language.
fn numbers(line: &str) -> Option<(u32, u32)> {
    let version = line
        .split_whitespace()
        .rfind(|word| word.starts_with(|c: char| c.is_ascii_digit()))?;
    let mut parts = version.split(['.', '-']).map(str::parse);
    Some((parts.next()?.ok()?, parts.next()?.ok()?))
}

fn read(mut from: impl Read + Send + 'static) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut all = Vec::new();
        let _ = from.read_to_end(&mut all);
        all
    })
}

fn text(from: JoinHandle<Vec<u8>>) -> String {
    let all = from.join().unwrap_or_default();
    String::from_utf8_lossy(&all).trim().to_owned()
}

fn silent(limit: Duration) -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        format!("WSL did not answer within {} s", limit.as_secs()),
    )
}

/// Waits for the end of `child`, and ends it itself after `limit`.
pub(crate) fn end(child: &mut Child, limit: Duration) -> io::Result<Option<i32>> {
    let until = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.code());
        }
        if Instant::now() >= until {
            child.kill()?;
            child.wait()?;
            return Err(silent(limit));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_in_any_language() {
        assert_eq!(numbers("Kernel version: 6.18.58.1-1"), Some((6, 18)));
        assert_eq!(numbers("Versão do kernel: 5.15.167.4-1"), Some((5, 15)));
        assert_eq!(numbers("内核版本： 6.6.87.2-1"), Some((6, 6)));
        assert_eq!(numbers("no number"), None);
    }
}
