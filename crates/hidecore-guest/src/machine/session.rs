//! A program in a machine, as its user (ADR 0023, 6). The machine's systemd
//! starts it, with PAM, so that it has all a login has: a user manager, a
//! runtime folder, a place among the sessions.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use hidecore_core::machine::{MAX_PIECE, Piece, Pieces, Session, Size, Terminal};
use hidecore_guest::root::Root;
use hidecore_guest::users::{USER, User, user_in};
use rustix::fs::{Gid, Mode, OFlags, Uid, fchmod, fchown};
use rustix::pty::{OpenptFlags, ioctl_tiocgptpeer, ptsname, unlockpt};
use rustix::termios::{Winsize, tcsetwinsize};

use super::Machines;
use super::launch::{Beside, id_outside};
use super::system::Init;
use crate::environment::{kill_cgroup, remove_cgroup};
use crate::reaper::{Exit, reaper};

/// The group of terminals, the same number in every distribution.
const TTY: u32 = 5;

/// A session that began.
pub struct Begun {
    /// What runs in the machine for it.
    beside: Beside,
    /// The unit of systemd's that the program is.
    unit: Option<String>,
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
        let (pid, number, init) = self.running(&session.machine)?;
        let root = Root::at(&PathBuf::from(format!("/proc/{pid}/root")))?;
        let passwd = root.read("/etc/passwd")?;
        let user = user_in(&passwd)
            .ok_or_else(|| io::Error::other(format!("{} has no user {USER}", session.machine)))?;
        let folder = session
            .folder
            .as_deref()
            .filter(|folder| folder.starts_with('/') && root.is_folder(folder))
            .unwrap_or(user.home);
        let id = format!("session-{}", NEXT.fetch_add(1, Ordering::Relaxed));

        let give = |file: &OwnedFd, group: u32| {
            let (user, group) = (id_outside(number, USER), id_outside(number, group));
            fchown(file, Some(Uid::from_raw(user)), Some(Gid::from_raw(group)))
        };
        let mut streams = None;
        let mut terminal = None;
        let mut path = None;
        if let Some(Terminal { size, .. }) = &session.terminal {
            let (master, slave, name) = open_terminal(&root, *size, |slave| {
                give(slave, TTY)?;
                Ok(fchmod(slave, Mode::from_raw_mode(0o620))?)
            })?;
            path = Some(name);
            terminal = Some((master, slave));
        } else {
            let pipes = [io::pipe()?, io::pipe()?, io::pipe()?]
                .map(|(reader, writer)| (OwnedFd::from(reader), OwnedFd::from(writer)));
            // A program may open its `/dev/stdin` again.
            for (reader, writer) in &pipes {
                give(reader, USER)?;
                give(writer, USER)?;
            }
            streams = Some(pipes);
        }

        let kind = session.terminal.as_ref().map(|terminal| &*terminal.kind);
        let kind = kind.map(|kind| {
            let fits = |c: char| c.is_ascii_alphanumeric() || "-_.+".contains(c);
            match kind {
                kind if !kind.is_empty() && kind.chars().all(fits) => kind,
                _ => "linux",
            }
        });
        let unit = (init == Init::Systemd).then(|| format!("hidecore-{id}.service"));
        let run = match &unit {
            Some(unit) => by_systemd(unit, &user, folder, kind, path.as_deref(), &session.command),
            None => by_su(&user, folder, kind, &session.command),
        };
        let beside = Beside {
            machine: session.machine.clone(),
            pid,
            group: id,
            // systemd opens it by its name, for a session of its own.
            terminal: unit.is_none() && terminal.is_some(),
        };
        let mut command = beside.command(&run);
        let begun = if let Some((master, slave)) = terminal {
            if beside.terminal {
                command
                    .stdin(slave.try_clone()?)
                    .stdout(slave.try_clone()?)
                    .stderr(slave.try_clone()?);
            } else {
                command.stdin(Stdio::null());
            }
            Begun {
                beside,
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
            Begun {
                beside,
                unit,
                exit,
                input: Some(input.1.into()),
                output: output.0.into(),
                errors: Some(errors.0.into()),
                terminal: None,
            }
        };
        // It keeps the ends it was given until then.
        drop(command);
        Ok(begun)
    }
}

/// A unit of the machine's own systemd, which logs the user in with PAM.
fn by_systemd(
    unit: &str,
    user: &User<'_>,
    folder: &str,
    kind: Option<&str>,
    terminal: Option<&str>,
    program: &[String],
) -> Vec<String> {
    let mut run: Vec<String> = [
        "systemd-run",
        "--quiet",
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
    match terminal {
        Some(terminal) => {
            for property in ["StandardInput", "StandardOutput", "StandardError"] {
                run.push(format!("--property={property}=tty"));
            }
            run.push(format!("--property=TTYPath={terminal}"));
            run.push(format!("--setenv=TERM={}", kind.unwrap_or("linux")));
            run.push("--setenv=COLORTERM=truecolor".to_owned());
        }
        None => run.push("--pipe".to_owned()),
    }
    run.extend(["--", user.shell, "-l"].map(str::to_owned));
    if !program.is_empty() {
        // Through the user's shell, for the PATH a login has.
        run.extend(["-c", "exec \"$$@\"", user.shell].map(str::to_owned));
        // systemd puts variables in the place of `$NAME`, and has an option
        // against it only since version 254.
        run.extend(program.iter().map(|word| word.replace('$', "$$")));
    }
    run
}

/// A login where there is no systemd.
fn by_su(user: &User<'_>, folder: &str, kind: Option<&str>, program: &[String]) -> Vec<String> {
    let kind = format!("TERM={}", kind.unwrap_or("dumb"));
    // `su -l` starts the shell as a login's, but one that is given a command
    // reads the user's profile only if it is told to again.
    const SHELL: &str = "cd \"$1\"; exec \"$SHELL\" -l";
    const PROGRAM: &str = "folder=$1; shift; cd \"$folder\"; \
                           exec \"$SHELL\" -l -c 'exec \"$@\"' \"$SHELL\" \"$@\"";
    let script = if program.is_empty() { SHELL } else { PROGRAM };
    // What follows the name is the shell's, also when it looks like an option of
    // `su`'s own.
    let run = [
        "env", &kind, "su", "-l", "--", user.name, "-c", script, "sh", folder,
    ];
    run.into_iter()
        .map(str::to_owned)
        .chain(program.iter().cloned())
        .collect()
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
        let (beside, unit) = (&self.beside, self.unit);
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
                // The client left in the middle: so does the program. It may be
                // only starting, so it is told until it is over.
                while !over.load(Ordering::SeqCst) {
                    end(beside, unit.as_deref());
                    std::thread::sleep(Duration::from_millis(200));
                }
            });
            let exit = self.exit.recv();
            // What it left running in the background has the terminal, too.
            end(beside, None);
            if let Err(error) = remove_cgroup(&beside.cgroup()) {
                log!("{}: after a session: {error}", beside.machine);
            }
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

/// Ends what a session started, as far as it is there yet.
fn end(beside: &Beside, unit: Option<&str>) {
    // Without a unit it is all in its cgroup.
    let Some(unit) = unit else {
        match kill_cgroup(&beside.cgroup()) {
            // It is not there yet, or not any more.
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                log!("{}: ending a session: {error}", beside.machine);
            }
            _ => {}
        }
        return;
    };
    let beside = Beside {
        group: format!("{}-end", beside.group),
        terminal: false,
        ..beside.clone()
    };
    let mut command = beside.command(&["systemctl", "stop", unit]);
    command.stdin(Stdio::null()).stderr(Stdio::null());
    if let Ok(stopping) = reaper().spawn(&mut command) {
        let _ = stopping.exit.recv();
    }
    let _ = remove_cgroup(&beside.cgroup());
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
