//! A program on this very system, as the user this process runs as, in a session
//! of its own.
//!
//! A new session and its terminal can only be taken by the process itself, so
//! what is started is [`enter`], in a program of ours, which becomes the one that
//! was asked for.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, mpsc};

use hidecore_core::machine::{Size, Terminal};
use rustix::fs::{Mode, OFlags};
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::process::{
    Pid, Signal, WaitId, WaitIdOptions, ioctl_tiocsctty, kill_process_group, setsid, waitid,
};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use serde::{Deserialize, Serialize};

use crate::program::{Program, resize};

/// Has what [`enter`] is to become.
const BECOME: &str = "HIDECORE_BECOME";

#[derive(Serialize, Deserialize)]
struct Become {
    terminal: bool,
    program: PathBuf,
    args: Vec<String>,
}

/// What ends a program that was started, and whatever is in its group.
pub struct Leader(Arc<Mutex<Option<Pid>>>);

impl Leader {
    /// Tells it to end: as when its terminal is closed, then in so many words, and
    /// then it is ended. `times` is how often that was, five times a second.
    pub fn end(&self, times: u32) {
        let how = match times {
            0..5 => Signal::HUP,
            5..25 => Signal::TERM,
            _ => Signal::KILL,
        };
        // Held meanwhile: its number is nobody else's until it is let go.
        let pid = self.0.lock().expect("never poisoned");
        if let Some(pid) = *pid {
            let _ = kill_process_group(pid, how);
        }
    }
}

/// Starts a program. `ours` starts a program that calls [`enter`] first.
pub fn start(
    mut ours: Command,
    program: &Path,
    args: Vec<String>,
    folder: &Path,
    terminal: Option<&Terminal>,
) -> io::Result<(Program, Leader)> {
    let becomes = Become {
        terminal: terminal.is_some(),
        program: program.to_owned(),
        args,
    };
    ours.env(
        BECOME,
        serde_json::to_string(&becomes).map_err(io::Error::other)?,
    )
    .current_dir(folder);
    let (input, output, errors);
    if let Some(Terminal { kind, size }) = terminal {
        let (master, slave) = open_terminal(*size)?;
        ours.env("TERM", kind_of(kind))
            .env("COLORTERM", "truecolor")
            .stdin(slave.try_clone()?)
            .stdout(slave.try_clone()?)
            .stderr(slave);
        (input, output, errors) = (master.try_clone()?, master, None);
    } else {
        let [to, from, wrong] = [io::pipe()?, io::pipe()?, io::pipe()?];
        ours.stdin(to.0).stdout(from.1).stderr(wrong.1);
        (input, output, errors) = (
            OwnedFd::from(to.1).into(),
            OwnedFd::from(from.0).into(),
            Some(OwnedFd::from(wrong.0).into()),
        );
    }
    let mut child = ours.spawn()?;
    // It keeps the ends it was given until then.
    drop(ours);
    let pid = Pid::from_child(&child);
    let leader = Arc::new(Mutex::new(Some(pid)));
    let (tell, exit) = mpsc::channel();
    std::thread::spawn({
        let leader = leader.clone();
        move || {
            // Its number stays its own while nobody has asked how it ended.
            let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
            while let Err(rustix::io::Errno::INTR) = waitid(WaitId::Pid(pid), options) {}
            *leader.lock().expect("never poisoned") = None;
            let code = child.wait().map_or(1, |status| {
                let signal = status.signal().map(|signal| 128 + signal);
                status.code().or(signal).unwrap_or(1)
            });
            let _ = tell.send(code);
        }
    });
    let program = Program {
        exit: Box::new(move || exit.recv().unwrap_or(1)),
        input: Some(input),
        output,
        errors,
        terminal: terminal.is_some(),
        held: None,
    };
    Ok((program, Leader(leader)))
}

/// `$TERM` from somebody who may say anything.
fn kind_of(kind: &str) -> &str {
    let fits = |c: char| c.is_ascii_alphanumeric() || "-_.+".contains(c);
    if !kind.is_empty() && kind.len() < 64 && kind.chars().all(fits) {
        kind
    } else {
        "xterm-256color"
    }
}

/// Becomes the program that [`start`] was asked for, if this process was started
/// by it. Returns only if not, or if it cannot.
pub fn enter() -> io::Result<()> {
    let Ok(becomes) = std::env::var(BECOME) else {
        return Ok(());
    };
    let Become {
        terminal,
        program,
        args,
    } = serde_json::from_str(&becomes).map_err(io::Error::other)?;
    setsid()?;
    if terminal {
        ioctl_tiocsctty(rustix::stdio::stdin())?;
    }
    Err(Command::new(program).args(args).env_remove(BECOME).exec())
}

/// A new terminal: our end and the program's.
fn open_terminal(size: Size) -> io::Result<(File, OwnedFd)> {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    // Not for whatever else is started meanwhile.
    fcntl_setfd(&master, FdFlags::CLOEXEC)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let name = ptsname(&master, Vec::new())?;
    let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC;
    let slave = rustix::fs::open(name, flags, Mode::empty())?;
    resize(slave.as_fd(), size)?;
    Ok((master.into(), slave))
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    use hidecore_core::machine::{Piece, Pieces};

    use super::*;

    /// Not a test of its own: [`begin`] starts this program with it, to become
    /// another.
    #[test]
    fn becomes() {
        enter().unwrap();
    }

    fn begin(script: &str, terminal: Option<&Terminal>) -> (UnixStream, Leader) {
        let mut ours = Command::new(std::env::current_exe().unwrap());
        ours.args(["--exact", "own::tests::becomes", "--nocapture"]);
        let args = vec!["-c".to_owned(), script.to_owned()];
        let folder = Path::new("/usr");
        let (program, leader) = start(ours, Path::new("/bin/sh"), args, folder, terminal).unwrap();
        let (ours, theirs) = UnixStream::pair().unwrap();
        let ends = Leader(leader.0.clone());
        std::thread::spawn(move || program.carry(theirs, |times| ends.end(times)));
        (ours, leader)
    }

    /// All it said, without what the test's own harness says first, and its code.
    fn all_of(mut stream: &UnixStream) -> (String, String, i32) {
        let (mut output, mut errors) = (Vec::new(), Vec::new());
        let mut pieces = Pieces::default();
        let mut buffer = [0; 4096];
        loop {
            while let Some(piece) = pieces.next_piece().unwrap() {
                match piece {
                    Piece::Output(bytes) => output.extend(bytes),
                    Piece::Errors(bytes) => errors.extend(bytes),
                    Piece::Exit(code) => {
                        let text = |bytes| String::from_utf8(bytes).unwrap();
                        let output = text(output);
                        let (_, said) = output.split_once("BEGIN").unwrap_or(("", &output));
                        return (said.to_owned(), text(errors), code);
                    }
                    other => panic!("{other:?}"),
                }
            }
            let read = stream.read(&mut buffer).unwrap();
            assert!(read > 0, "it ended without its code");
            pieces.push(&buffer[..read]);
        }
    }

    #[test]
    fn streams_folder_and_code() {
        let script = "printf BEGIN; pwd; cat; echo wrong >&2; env | grep HIDECORE; exit 7";
        let (mut stream, _leader) = begin(script, None);
        for piece in [Piece::Input(b"given\n".to_vec()), Piece::Input(Vec::new())] {
            stream.write_all(&piece.encode()).unwrap();
        }
        let (output, errors, code) = all_of(&stream);
        assert_eq!(output, "/usr\ngiven\n");
        assert!(errors.ends_with("wrong\n"), "{errors}");
        assert_eq!(code, 7);
    }

    #[test]
    fn a_terminal_of_its_own() {
        let terminal = Terminal {
            kind: "xterm".into(),
            size: Size {
                columns: 91,
                rows: 17,
            },
        };
        let script = "printf BEGIN; test -t 0 && echo $TERM; stty size; : > /dev/tty && echo own";
        let (stream, _leader) = begin(script, Some(&terminal));
        let (output, _, code) = all_of(&stream);
        let output = output.replace('\r', "");
        assert_eq!((output.as_str(), code), ("xterm\n17 91\nown\n", 0));
        assert_eq!(kind_of("a b"), "xterm-256color");
    }

    #[test]
    fn it_ends_with_its_client() {
        for script in [
            "echo BEGIN; sleep 60",
            // Also one that does not want to, with what it started.
            "trap '' HUP; echo BEGIN; sleep 60 & wait; sleep 60",
            "trap '' HUP TERM; echo BEGIN; sleep 60; sleep 60",
        ] {
            let (mut stream, leader) = begin(script, None);
            let mut said = Vec::new();
            let mut buffer = [0; 4096];
            while !String::from_utf8_lossy(&said).contains("BEGIN") {
                let read = stream.read(&mut buffer).unwrap();
                said.extend(&buffer[..read]);
            }
            assert!(leader.0.lock().unwrap().is_some());
            drop(stream);
            let begin = Instant::now();
            while leader.0.lock().unwrap().is_some() {
                assert!(begin.elapsed() < Duration::from_secs(10), "{script}");
                std::thread::sleep(Duration::from_millis(20));
            }
            // It has no number any more that could be somebody else's.
            leader.end(25);
        }
    }

    #[test]
    fn a_signal_is_a_code_too() {
        let (stream, _leader) = begin("echo BEGIN; kill -TERM $$", None);
        assert_eq!(all_of(&stream).2, 128 + 15);
    }
}
