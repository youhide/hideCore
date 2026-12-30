//! A program on this very system, as the user this process runs as.
//!
//! With a terminal it gets a console of our own making. The first program in that is
//! [`enter`], in a program of ours, which starts the one that was asked for: so its words are
//! put into a line by Rust's library, which knows how each kind of program takes them apart.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::windows::io::OwnedHandle;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, mpsc};

use hidecore_core::machine::Terminal;
use hidecore_platform::windows::{Job, console, pseudo};
use serde::{Deserialize, Serialize};

use crate::program::{Held, Program};

/// Has what [`enter`] is to start.
const BECOME: &str = "HIDECORE_BECOME";

#[derive(Serialize, Deserialize)]
struct Become {
    program: PathBuf,
    args: Vec<String>,
}

/// What ends a program that was started, and all that it started.
pub struct Leader {
    job: Arc<Mutex<Option<Job>>>,
    terminal: bool,
}

impl Leader {
    /// Ends it. One in a terminal has been told already, by that being closed, and has until
    /// the 25th time. Another cannot be told.
    pub fn end(&self, times: u32) {
        if self.terminal && times < 25 {
            return;
        }
        if let Some(job) = &*self.job.lock().expect("never poisoned") {
            let _ = job.end();
        }
    }
}

/// Starts a program with this process's environment and `more`. `ours` starts a program that
/// calls [`enter`] first.
pub fn start(
    ours: &Command,
    program: &Path,
    args: Vec<String>,
    more: Vec<(OsString, OsString)>,
    folder: &Path,
    terminal: Option<&Terminal>,
) -> io::Result<(Program, Leader)> {
    let (wait, job, input, output, errors, held): (Wait, _, File, File, _, _);
    if let Some(Terminal { size, .. }) = terminal {
        let becomes = Become {
            program: program.to_owned(),
            args,
        };
        let becomes = serde_json::to_string(&becomes).map_err(io::Error::other)?;
        let mut more = more;
        more.push((BECOME.into(), becomes.into()));
        let args: Vec<&OsStr> = ours.get_args().collect();
        let size = (size.columns, size.rows);
        let started = pseudo::start(ours.get_program().as_ref(), &args, more, folder, size, true)?;
        let child = started.child;
        wait = Box::new(move || child.wait());
        (job, input, output) = (started.job, started.input, started.output);
        let console = Held::new(started.console, input.try_clone()?);
        (errors, held) = (None, Some(console));
    } else {
        let [to, from, wrong] = [io::pipe()?, io::pipe()?, io::pipe()?];
        let mut command = Command::new(program);
        command
            .args(args)
            .envs(more)
            .current_dir(folder)
            .stdin(to.0)
            .stdout(from.1)
            .stderr(wrong.1);
        let (mut child, its_job) = Job::start(&mut command)?;
        wait = Box::new(move || {
            let code = child.wait()?.code();
            Ok(code.unwrap_or(1).cast_unsigned())
        });
        (job, input, output) = (its_job, file(to.1), file(from.0));
        (errors, held) = (Some(file(wrong.0)), None);
        // `command` keeps the ends that it was given until here.
    }
    let job = Arc::new(Mutex::new(Some(job)));
    let (tell, exit) = mpsc::channel();
    std::thread::spawn({
        let job = job.clone();
        move || {
            let code = wait().unwrap_or(1).cast_signed();
            // What it left running goes on, as it does elsewhere.
            let job = job.lock().expect("never poisoned").take();
            if let Some(job) = job {
                let _ = job.leave();
            }
            let _ = tell.send(code);
        }
    });
    let program = Program {
        exit: Box::new(move || exit.recv().unwrap_or(1)),
        input: Some(input),
        output,
        errors,
        terminal: terminal.is_some(),
        held,
    };
    let terminal = terminal.is_some();
    Ok((program, Leader { job, terminal }))
}

type Wait = Box<dyn FnOnce() -> io::Result<u32> + Send>;

fn file(pipe: impl Into<OwnedHandle>) -> File {
    pipe.into().into()
}

/// Runs the program that [`start`] was asked for, if this process was started by it, and ends
/// with its exit code. Returns only if not, or if it cannot.
pub fn enter() -> io::Result<()> {
    let Ok(becomes) = std::env::var(BECOME) else {
        return Ok(());
    };
    let Become { program, args } = serde_json::from_str(&becomes).map_err(io::Error::other)?;
    // Ctrl+C is for that one, and this has to be there for its code.
    console::interrupt_others()?;
    let status = Command::new(&program)
        .args(args)
        .env_remove(BECOME)
        .status()
        .map_err(|error| io::Error::other(format!("{}: {error}", program.display())))?;
    std::process::exit(status.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};

    use hidecore_core::machine::{Piece, Pieces, Size};

    use super::*;
    use crate::Stream;

    /// Not a test of its own: [`begin`] starts this program with it, to run another.
    #[test]
    fn becomes() {
        enter().unwrap();
    }

    static TERMINAL: Terminal = Terminal {
        kind: String::new(),
        size: Size {
            columns: 91,
            rows: 17,
        },
    };

    fn system(name: &str) -> PathBuf {
        let root = std::env::var_os("SystemRoot").unwrap();
        Path::new(&root).join("System32").join(name)
    }

    fn begin(program: &Path, args: &[&str], terminal: bool) -> (Stream, Arc<Mutex<Option<Job>>>) {
        let mut ours = Command::new(std::env::current_exe().unwrap());
        ours.args(["--exact", "own::tests::becomes", "--nocapture"]);
        let args = args.iter().map(|&arg| arg.to_owned()).collect();
        let more = vec![("GIVEN".into(), "ação".into())];
        let folder = system("drivers");
        let terminal = terminal.then_some(&TERMINAL);
        let (program, leader) = start(&ours, program, args, more, &folder, terminal).unwrap();
        let (ours, theirs) = Stream::pair().unwrap();
        let job = leader.job.clone();
        std::thread::spawn(move || program.carry(theirs, |times| leader.end(times)));
        (ours, job)
    }

    fn powershell(script: &str, terminal: bool) -> (Stream, Arc<Mutex<Option<Job>>>) {
        let program = system(r"WindowsPowerShell\v1.0\powershell.exe");
        begin(&program, &["-NoProfile", "-Command", script], terminal)
    }

    /// All it said, and its code.
    fn all_of(stream: &mut Stream) -> (String, String, i32) {
        let (mut output, mut errors) = (Vec::new(), Vec::new());
        let mut pieces = Pieces::default();
        let mut buffer = [0; 4096];
        loop {
            while let Some(piece) = pieces.next_piece().unwrap() {
                match piece {
                    Piece::Output(bytes) => output.extend(bytes),
                    Piece::Errors(bytes) => errors.extend(bytes),
                    Piece::Exit(code) => {
                        let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
                        return (text(output), text(errors), code);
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
        let script = "[Console]::OutputEncoding = [Text.Encoding]::UTF8; (Get-Location).Path; \
                      $env:GIVEN; [Console]::In.ReadToEnd(); [Console]::Error.Write('wrong'); exit 7";
        let (mut stream, _job) = powershell(script, false);
        for piece in [Piece::Input(b"given".to_vec()), Piece::Input(Vec::new())] {
            stream.write_all(&piece.encode()).unwrap();
        }
        let (output, errors, code) = all_of(&mut stream);
        let output: Vec<_> = output.trim_start_matches('\u{feff}').lines().collect();
        let folder = system("drivers");
        assert_eq!(
            output[0].to_lowercase(),
            folder.to_str().unwrap().to_lowercase()
        );
        assert_eq!(output[1..], ["ação", "given"]);
        assert_eq!((errors.as_str(), code), ("wrong", 7));
    }

    #[test]
    fn a_terminal_of_its_own() {
        let script = "$w = $Host.UI.RawUI.WindowSize; \"[$($w.Width) $($w.Height)]\"; \
                      \"[$([Console]::IsInputRedirected)]\"; \"[$(Read-Host)]\"; exit 300";
        let (mut stream, _job) = powershell(script, true);
        // This terminal does not say where its cursor is, which is made up for.
        let typed = Piece::Input("typed\r".as_bytes().to_vec());
        stream.write_all(&typed.encode()).unwrap();
        let (output, errors, code) = all_of(&mut stream);
        for said in ["[91 17]", "[False]", "[typed]"] {
            assert!(output.contains(said), "{said}: {output:?}");
        }
        assert_eq!((errors.as_str(), code), ("", 300));
    }

    /// Reads until `until` was said.
    fn wait_for(stream: &mut Stream, until: &str) {
        let mut said = Vec::new();
        let mut buffer = [0; 4096];
        while !String::from_utf8_lossy(&said).contains(until) {
            let read = stream.read(&mut buffer).unwrap();
            assert!(read > 0, "it ended without {until}");
            said.extend(&buffer[..read]);
        }
    }

    /// What a terminal shows of it: Windows says something to the terminal itself at any
    /// moment, also in the middle of a word.
    fn shown(output: &str) -> String {
        let mut parts = output.split("\x1b[");
        let first = parts.next().unwrap_or_default().to_owned();
        parts.fold(first, |shown, part| {
            let end = part.find(|c: char| matches!(c, '@'..='~'));
            shown + end.map_or("", |end| &part[end + 1..])
        })
    }

    #[test]
    fn ctrl_c_is_for_the_program() {
        assert_eq!(shown("a\x1b[?9001lb\x1b[1;1H\x1b[mc"), "abc");
        let program = system("ping.exe");
        let start = Instant::now();
        let (mut stream, _job) = begin(&program, &["-t", "127.0.0.1"], true);
        let send = |stream: &mut Stream, bytes: &[u8]| {
            let typed = Piece::Input(bytes.to_vec());
            stream.write_all(&typed.encode()).unwrap();
        };
        // A terminal says where its cursor is, and then nobody waits.
        send(&mut stream, b"\x1b[1;1R");
        wait_for(&mut stream, "127.0.0.1");
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
        // Until its first answer it may not listen to Ctrl+C yet, which then only ends it.
        wait_for(&mut stream, "TTL");
        send(&mut stream, &[3]);
        let (output, ..) = all_of(&mut stream);
        assert!(shown(&output).contains("Control-C"), "{output:?}");
    }

    #[test]
    fn it_ends_with_its_client() {
        for terminal in [false, true] {
            let (mut stream, job) = powershell("'BEGIN'; ping -t 127.0.0.1", terminal);
            wait_for(&mut stream, "BEGIN");
            assert!(job.lock().unwrap().is_some());
            drop(stream);
            let begin = Instant::now();
            while job.lock().unwrap().is_some() {
                assert!(
                    begin.elapsed() < Duration::from_secs(10),
                    "terminal: {terminal}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    #[test]
    fn what_it_leaves_running_does_not_hold_it() {
        // The other one has the same output, and goes on for a minute. A busy computer may need
        // many seconds to start PowerShell.
        let script = "$i = New-Object Diagnostics.ProcessStartInfo ping, '-n 60 -w 1000 127.0.0.1'; \
                      $i.UseShellExecute = $false; $p = [Diagnostics.Process]::Start($i); \
                      Start-Sleep 1; \"PID $($p.Id).\"";
        let begin = Instant::now();
        let (mut stream, _job) = powershell(script, false);
        let (output, _, code) = all_of(&mut stream);
        assert_eq!(code, 0);
        assert!(
            begin.elapsed() < Duration::from_secs(40),
            "{:?}",
            begin.elapsed()
        );
        let (_, pid) = output.split_once("PID ").unwrap();
        let pid = pid.split_once('.').unwrap().0;
        let filter = format!("PID eq {pid}");
        let list = Command::new(system("tasklist.exe"))
            .args(["/FI", &filter])
            .output();
        let _ = Command::new(system("taskkill.exe"))
            .args(["/F", "/PID", pid])
            .output();
        let list = String::from_utf8_lossy(&list.unwrap().stdout).into_owned();
        assert!(list.contains(pid), "it was ended: {list}");
    }
}
