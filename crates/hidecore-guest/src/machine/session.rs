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
use std::sync::{Arc, OnceLock, mpsc};
use std::time::{Duration, Instant};

use hidecore_core::machine::{MAX_PIECE, Piece, Pieces, Session, Size, Terminal};
use hidecore_guest::root::Root;
use hidecore_guest::users::{USER, User, user_in};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::{Gid, Mode, OFlags, Uid, fchmod, fchown};
use rustix::io::Errno;
use rustix::process::Signal;
use rustix::pty::{OpenptFlags, ioctl_tiocgptpeer, ptsname, unlockpt};
use rustix::termios::{Winsize, tcsetwinsize};
use rustix::time::Timespec;

use super::launch::{Beside, id_outside};
use super::look::each_process;
use super::system::Init;
use super::{Kept, Machines};
use crate::reaper::{Exit, reaper, signal};

/// The group of terminals, the same number in every distribution.
const TTY: u32 = 5;

/// A session that began.
pub struct Begun {
    /// Counts it as open.
    _open: Open,
    /// The process that holds it, whose number is that of its session.
    leader: i32,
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

/// One of the sessions that are open in a machine, until it is dropped.
pub struct Open {
    machines: Arc<Machines>,
    machine: Arc<Kept>,
}

impl Open {
    pub fn new(machines: &Arc<Machines>, name: &str) -> io::Result<Self> {
        let machine = machines.get(name)?;
        machine.sessions.fetch_add(1, Ordering::SeqCst);
        machines.tell();
        Ok(Self {
            machines: machines.clone(),
            machine,
        })
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // What it left has to be known before nobody seems to use the machine.
        self.machine.sessions.fetch_sub(1, Ordering::SeqCst);
        self.machine
            .seen
            .lock()
            .expect("never poisoned")
            .look_again();
        self.machines.tell();
    }
}

impl Machines {
    /// Starts what `session` asks for in a machine that runs.
    pub fn session(self: &Arc<Self>, session: &Session) -> io::Result<Begun> {
        let open = Open::new(self, &session.machine)?;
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
            let spawned = reaper().spawn(&mut command)?;
            Begun {
                _open: open,
                leader: spawned.pid,
                beside,
                unit,
                exit: spawned.exit,
                input: Some(master.try_clone()?),
                output: master,
                errors: None,
                terminal: Some(slave),
            }
        } else {
            let [input, output, errors] = streams.expect("one or the other");
            command.stdin(input.0).stdout(output.1).stderr(errors.1);
            let spawned = reaper().spawn(&mut command)?;
            Begun {
                _open: open,
                leader: spawned.pid,
                beside,
                unit,
                exit: spawned.exit,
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
        // When the program ended, so that nobody waits for what it left running
        // with its output.
        let ended = OnceLock::new();
        let ended = &ended;
        let pass_on = |from: File, piece: fn(Vec<u8>) -> Piece| {
            let mut from = from;
            let mut buffer = vec![0; MAX_PIECE];
            // A terminal that nobody has open any more is an error to read.
            while more_comes(&from, ended)
                && let Ok(len @ 1..) = from.read(&mut buffer)
            {
                if send(piece(buffer[..len].to_vec())).is_err() {
                    break;
                }
            }
        };
        let input = self.input.take();
        let over = AtomicBool::new(false);
        let over = &over;
        let (beside, unit, leader) = (&self.beside, self.unit, self.leader);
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
                for times in 0.. {
                    if over.load(Ordering::SeqCst) {
                        break;
                    }
                    match &unit {
                        Some(unit) => end_unit(beside, unit),
                        None => end_session(beside, leader, times > 5),
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            });
            let exit = self.exit.recv();
            let _ = ended.set(Instant::now());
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

/// Waits until there is something to read, or nothing more to wait for: the
/// program ended, and what it said is all read. What it left running may go on
/// for ever.
fn more_comes(from: &File, ended: &OnceLock<Instant>) -> bool {
    const LAST_WORDS: Duration = Duration::from_secs(1);
    loop {
        let after = ended.get().map(Instant::elapsed);
        if after.is_some_and(|after| after > LAST_WORDS) {
            return false;
        }
        let wait = Timespec {
            tv_sec: 0,
            tv_nsec: 50_000_000,
        };
        match poll(&mut [PollFd::new(from, PollFlags::IN)], Some(&wait)) {
            Ok(0) if after.is_some() => return false,
            Ok(0) | Err(Errno::INTR) => {}
            // Also at its end, which reading says.
            _ => return true,
        }
    }
}

/// Ends a session where systemd has it, as far as it is there yet.
fn end_unit(beside: &Beside, unit: &str) {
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
}

/// The same where there is no systemd: as when a terminal is closed, and if that
/// does not do, for good. What has made a session of its own, as `tmux` does, is
/// meant to stay.
fn end_session(beside: &Beside, leader: i32, for_good: bool) {
    let how = if for_good { Signal::KILL } else { Signal::HUP };
    each_process(&beside.cgroup(), &mut |pid| {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        // The leader waits for the others, and has their exit code.
        if session_of(&stat) == Some(leader)
            && let Ok(pid) = pid.parse()
            && pid != leader
        {
            signal(pid, how);
        }
    });
}

/// The session a process is in, from its `/proc/PID/stat`: `1 (name) S 0 1 1 …`,
/// where the name can hold anything.
fn session_of(stat: &str) -> Option<i32> {
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(3)?.parse().ok()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_session_of_a_process() {
        assert_eq!(session_of("12 (a) b) S 1 12 9 0 -1 4194560"), Some(9));
        assert_eq!(session_of("12 (sh) S"), None);
        assert_eq!(session_of(""), None);
    }
}
