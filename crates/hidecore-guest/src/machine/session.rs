//! A program in a machine, as its user (ADR 0023, 6). The machine's systemd
//! starts it, with PAM, so that it has all a login has: a user manager, a
//! runtime folder, a place among the sessions.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;

use hidecore_core::machine::{MAX_PIECE, Piece, Pieces, Session, Size, Terminal};
use hidecore_guest::root::Root;
use hidecore_guest::users::{USER, home_and_shell};
use rustix::fs::{Gid, Mode, OFlags, Uid, fchmod, fchown};
use rustix::pty::{OpenptFlags, ioctl_tiocgptpeer, ptsname, unlockpt};
use rustix::termios::{Winsize, tcsetwinsize};

use super::Machines;
use super::launch::id_outside;
use crate::init::AGENT;
use crate::reaper::{Exit, reaper};

/// The group of terminals, the same number in every distribution.
const TTY: u32 = 5;

/// A session that began.
pub struct Begun {
    /// Runs a program as the machine's root.
    enter: [String; 2],
    unit: String,
    exit: mpsc::Receiver<Exit>,
    /// Where its input goes.
    input: Option<File>,
    output: File,
    errors: Option<File>,
    /// The program's end of its terminal: ours fails to read while nobody has
    /// that one open, as before the program does.
    terminal: Option<OwnedFd>,
}

impl Machines {
    /// Starts what `session` asks for in a machine that runs.
    pub fn session(&self, session: &Session) -> io::Result<Begun> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let (init, number) = self.running(&session.machine)?;
        let root = Root::at(&PathBuf::from(format!("/proc/{init}/root")))?;
        let passwd = root.read("/etc/passwd")?;
        let (home, shell) = home_and_shell(&passwd)
            .ok_or_else(|| io::Error::other(format!("{} has no user {USER}", session.machine)))?;
        let folder = session
            .folder
            .as_deref()
            .filter(|folder| folder.starts_with('/') && root.is_folder(folder))
            .unwrap_or(home);

        let unit = format!(
            "hidecore-session-{}.service",
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let mut run: Vec<String> = [
            "systemd-run",
            "--quiet",
            // What the user wrote, dollar signs and all.
            "--expand-environment=no",
            "--wait",
            "--collect",
            "--service-type=exec",
            "--description=hidecore shell",
            "--property=PAMName=login",
        ]
        .map(str::to_owned)
        .to_vec();
        run.push(format!("--unit={unit}"));
        run.push(format!("--uid={USER}"));
        run.push(format!("--working-directory={folder}"));

        let user = id_outside(number, USER);
        let give = |file: &OwnedFd, group: u32| {
            let group = id_outside(number, group);
            fchown(file, Some(Uid::from_raw(user)), Some(Gid::from_raw(group)))
        };
        let mut streams = None;
        let mut terminal = None;
        if let Some(Terminal { kind, size }) = &session.terminal {
            let (master, slave, name) = open_terminal(&root, *size, |slave| {
                give(slave, TTY)?;
                Ok(fchmod(slave, Mode::from_raw_mode(0o620))?)
            })?;
            for property in ["StandardInput", "StandardOutput", "StandardError"] {
                run.push(format!("--property={property}=tty"));
            }
            run.push(format!("--property=TTYPath={name}"));
            let fits = |c: char| c.is_ascii_alphanumeric() || "-_.+".contains(c);
            if !kind.is_empty() && kind.chars().all(fits) {
                run.push(format!("--setenv=TERM={kind}"));
            }
            run.push("--setenv=COLORTERM=truecolor".to_owned());
            terminal = Some((master, slave));
        } else {
            run.push("--pipe".to_owned());
            let pipes = [io::pipe()?, io::pipe()?, io::pipe()?]
                .map(|(reader, writer)| (OwnedFd::from(reader), OwnedFd::from(writer)));
            // A program may open its `/dev/stdin` again.
            for (reader, writer) in &pipes {
                give(reader, USER)?;
                give(writer, USER)?;
            }
            streams = Some(pipes);
        }
        run.push("--".to_owned());
        run.push(shell.to_owned());
        run.push("-l".to_owned());
        if !session.command.is_empty() {
            // Through the user's shell, for the PATH a login has.
            run.extend(["-c", "exec \"$@\"", shell].map(str::to_owned));
            run.extend(session.command.iter().cloned());
        }

        let enter = [session.machine.clone(), init.to_string()];
        let mut command = Command::new(AGENT);
        command.arg("machine-enter").args(&enter).args(&run);
        let begun = if let Some((master, slave)) = terminal {
            command.stdin(Stdio::null());
            Begun {
                enter,
                unit,
                exit: reaper().spawn(&mut command)?.exit,
                input: Some(master.try_clone()?),
                output: master,
                errors: None,
                terminal: Some(slave),
            }
        } else {
            let [input, output, errors] = streams.expect("one or the other");
            command.stdin(input.0).stdout(output.1).stderr(errors.1);
            let exit = reaper().spawn(&mut command)?.exit;
            // It keeps the ends it was given until then.
            drop(command);
            Begun {
                enter,
                unit,
                exit,
                input: Some(input.1.into()),
                output: output.0.into(),
                errors: Some(errors.0.into()),
                terminal: None,
            }
        };
        Ok(begun)
    }
}

/// A new terminal of the machine's own: our end of it, the program's, and the
/// name of that one there.
fn open_terminal(
    root: &Root,
    size: Size,
    give: impl FnOnce(&OwnedFd) -> io::Result<()>,
) -> io::Result<(File, OwnedFd, String)> {
    let flags = OFlags::RDWR | OFlags::NOCTTY;
    let master = root.open("/dev/pts/ptmx", flags, Mode::empty())?;
    // Fails for anything that is not a terminal's.
    unlockpt(&master)?;
    let name = ptsname(&master, Vec::new())?;
    let slave = ioctl_tiocgptpeer(
        &master,
        OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC,
    )?;
    give(&slave)?;
    resize(master.as_fd(), size)?;
    Ok((master.into(), slave, name.to_string_lossy().into_owned()))
}

fn resize(terminal: impl AsFd, size: Size) -> io::Result<()> {
    let size = Winsize {
        ws_row: size.rows,
        ws_col: size.columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    Ok(tcsetwinsize(terminal, size)?)
}

impl Begun {
    /// Carries the session to its end over `client`. Blocking.
    pub fn carry(mut self, client: UnixStream) -> io::Result<()> {
        let to_client = std::sync::Mutex::new(client.try_clone()?);
        let send = |piece: Piece| {
            let mut client = to_client.lock().expect("never poisoned");
            client.write_all(&piece.encode())
        };
        let pass_on = |from: File, piece: fn(Vec<u8>) -> Piece| {
            let mut from = from;
            let mut buffer = vec![0; MAX_PIECE];
            // A terminal that nobody has open any more is an error to read.
            while let Ok(len @ 1..) = from.read(&mut buffer) {
                if send(piece(buffer[..len].to_vec())).is_err() {
                    break;
                }
            }
        };
        let input = self.input.take();
        let over = AtomicBool::new(false);
        let over = &over;
        let (enter, unit) = (self.enter, self.unit);
        let terminal = self.terminal.is_some();
        let slave = self.terminal;
        std::thread::scope(|scope| {
            let output = scope.spawn(|| pass_on(self.output, Piece::Output));
            let errors = self
                .errors
                .map(|errors| scope.spawn(|| pass_on(errors, Piece::Errors)));
            let hearing = client.try_clone()?;
            scope.spawn(move || {
                hear(hearing, input, terminal);
                if !over.load(Ordering::SeqCst) {
                    // The client left in the middle: so does the program.
                    let mut command = Command::new(AGENT);
                    command
                        .arg("machine-enter")
                        .args(&enter)
                        .args(["systemctl", "stop", "--no-block", &unit])
                        .stdin(Stdio::null())
                        .stderr(Stdio::null());
                    let _ = reaper().spawn(&mut command);
                }
            });
            let exit = self.exit.recv();
            drop(slave);
            // All it said, before that it ended.
            let _ = output.join();
            let _ = errors.map(std::thread::ScopedJoinHandle::join);
            let code = exit.ok().and_then(|exit| exit.code).unwrap_or(1);
            let _ = send(Piece::Exit(code));
            over.store(true, Ordering::SeqCst);
            client.shutdown(std::net::Shutdown::Both)
        })
    }
}

/// Gives the program what the client sends, until either is gone.
fn hear(mut client: UnixStream, mut input: Option<File>, terminal: bool) {
    let mut pieces = Pieces::default();
    let mut buffer = vec![0; MAX_PIECE];
    loop {
        match pieces.next_piece() {
            Ok(Some(Piece::Input(bytes))) => {
                if !bytes.is_empty() {
                    if let Some(input) = &mut input {
                        // It may not want any more.
                        let _ = input.write_all(&bytes);
                    }
                } else if !terminal {
                    input = None;
                }
                continue;
            }
            Ok(Some(Piece::Resize(size))) => {
                if let Some(input) = input.as_ref().filter(|_| terminal) {
                    let _ = resize(input, size);
                }
                continue;
            }
            Ok(None) => {}
            Ok(Some(_)) | Err(_) => return,
        }
        match client.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(len) => pieces.push(&buffer[..len]),
        }
    }
}
