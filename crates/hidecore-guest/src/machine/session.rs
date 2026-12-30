//! A program in a machine, as its user or its root (ADR 0023, 6). The machine's systemd
//! starts it, with PAM, so that it has all a login has: a user manager, a
//! runtime folder, a place among the sessions.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};

use hidecore_core::desktop::{For, PLACE, SOCKET, X11_SOCKET};
use hidecore_core::machine::{Session, Size, Terminal};
use hidecore_guest::root::Root;
use hidecore_guest::users::{USER, User, groups_of, user_in};
use hidecore_session::{Program, resize};
use rustix::fs::{Gid, Mode, OFlags, Uid, fchmod, fchown};
use rustix::process::Signal;
use rustix::pty::{OpenptFlags, ioctl_tiocgptpeer, ptsname, unlockpt};

use super::launch::Beside;
use super::look::each_process;
use super::system::Init;
use super::{Kept, Machines};
use crate::init::{WINDOWS, X11};
use crate::reaper::{Exit, reaper, signal};
use crate::x11;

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
    program: Program,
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
        let (pid, ids, init) = self.running(&session.machine)?;
        let root = Root::at(&PathBuf::from(format!("/proc/{pid}/root")))?;
        let passwd = root.read("/etc/passwd")?;
        let id = if session.root { 0 } else { USER };
        let user = user_in(&passwd, id)
            .ok_or_else(|| io::Error::other(format!("{} has no user {id}", session.machine)))?;
        let folder = session
            .folder
            .as_deref()
            .filter(|folder| folder.starts_with('/') && root.is_folder(folder))
            .unwrap_or(user.home);
        let id = format!("session-{}", NEXT.fetch_add(1, Ordering::Relaxed));

        let give = |file: &OwnedFd, group: u32| {
            let (user, group) = (ids.outside(user.id), ids.outside(group));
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
                give(reader, user.group)?;
                give(writer, user.group)?;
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
        let machine = For::Machine(session.machine.clone());
        let mut desktop = Vec::new();
        if machine.folder(Path::new(WINDOWS)).join(SOCKET).exists() {
            desktop.push(way_to_windows());
            desktop.extend(drawing(&root));
        }
        if machine.folder(Path::new(X11)).join(X11_SOCKET).exists() {
            match x11::link(&root, ids.outside(0)) {
                Ok(true) => desktop.push(X11_SCREEN.to_owned()),
                Ok(false) => {}
                Err(error) => log!("machine {}: X11 programs: {error}", session.machine),
            }
        }
        let unit = (init == Init::Systemd).then(|| format!("hidecore-{id}.service"));
        let run = match &unit {
            Some(unit) => {
                let terminal = path.as_deref();
                by_systemd(
                    unit,
                    &user,
                    folder,
                    kind,
                    terminal,
                    &desktop,
                    &session.command,
                )
            }
            None => by_ourselves(&user, folder, kind, &desktop, &session.command),
        };
        let beside = Beside {
            machine: session.machine.clone(),
            pid,
            group: id,
            // systemd opens it by its name, for a session of its own.
            terminal: unit.is_none() && terminal.is_some(),
        };
        let mut command = if unit.is_some() {
            beside.command(&run)
        } else {
            let mut who = vec![user.id, user.group];
            who.extend(groups_of(
                &user,
                &root.read("/etc/group").unwrap_or_default(),
            ));
            beside.command_as(&who, &run)
        };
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
                program: Program {
                    exit: code_of(spawned.exit),
                    input: Some(master.try_clone()?),
                    output: master,
                    errors: None,
                    terminal: true,
                    held: Some(slave),
                },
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
                program: Program {
                    exit: code_of(spawned.exit),
                    input: Some(input.1.into()),
                    output: output.0.into(),
                    errors: Some(errors.0.into()),
                    terminal: false,
                    held: None,
                },
            }
        };
        // It keeps the ends it was given until then.
        drop(command);
        Ok(begun)
    }
}

/// Waits for the end of a program of the agent's, and says its exit code.
fn code_of(exit: mpsc::Receiver<Exit>) -> Box<dyn FnOnce() -> i32 + Send> {
    Box::new(move || exit.recv().ok().and_then(|exit| exit.code).unwrap_or(1))
}

/// What opens web addresses for programs that look for a browser themselves and see
/// no desktop, as Python's do. Set before the user's profile, which may say
/// otherwise.
const BROWSER: &str = "BROWSER=xdg-open";

/// Where programs find the desktop. With a whole path they need nothing else of it.
fn way_to_windows() -> String {
    format!("WAYLAND_DISPLAY={PLACE}/{SOCKET}")
}

/// Where Linux has its graphics processors.
const GRAPHICS: &str = "/dev/dri";

/// Without one, programs with GTK 4 have Mesa play one, and take much longer for a whole picture than
/// if they draw by themselves (docs/spikes/linux-windows.md). What the machine has counts, and
/// not what the agent sees. Set before the user's profile, as [`BROWSER`].
fn drawing(root: &Root) -> Option<String> {
    (!root.is_folder(GRAPHICS)).then(|| "GSK_RENDERER=cairo".to_owned())
}

/// The same for those that know only X11, once [`x11::link`] was there.
const X11_SCREEN: &str = "DISPLAY=:0";

/// A unit of the machine's own systemd, which logs the user in with PAM.
fn by_systemd(
    unit: &str,
    user: &User<'_>,
    folder: &str,
    kind: Option<&str>,
    terminal: Option<&str>,
    desktop: &[String],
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
        // An interactive shell ends with its terminal, and not by a SIGTERM: without
        // this, systemd waits 90 s before it ends one whose window is closed.
        "--property=SendSIGHUP=yes",
    ]
    .map(str::to_owned)
    .to_vec();
    run.push(format!("--unit={unit}"));
    run.push(format!("--uid={}", user.id));
    run.push(format!("--working-directory={folder}"));
    run.push(format!("--setenv={BROWSER}"));
    run.extend(desktop.iter().map(|way| format!("--setenv={way}")));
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

/// A login where there is no systemd, for a process that is that user already. A machine need
/// not have `su`.
fn by_ourselves(
    user: &User<'_>,
    folder: &str,
    kind: Option<&str>,
    desktop: &[String],
    program: &[String],
) -> Vec<String> {
    let mut run = vec![
        "env".to_owned(),
        format!("HOME={}", user.home),
        format!("SHELL={}", user.shell),
        format!("USER={}", user.name),
        format!("LOGNAME={}", user.name),
        format!("TERM={}", kind.unwrap_or("dumb")),
        BROWSER.to_owned(),
    ];
    run.extend(desktop.iter().cloned());
    // Without the folder it begins where every login could.
    // The user's shell is the first that counts itself.
    let script = "cd \"$1\"; shift; unset SHLVL; exec \"$@\"";
    run.extend(["sh", "-c", script, "sh", folder, user.shell, "-l"].map(str::to_owned));
    if !program.is_empty() {
        run.extend(["-c", "exec \"$@\"", user.shell].map(str::to_owned));
        run.extend(program.iter().cloned());
    }
    run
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

impl Begun {
    /// Carries the session to its end over `client`. Blocking.
    pub fn carry(self, client: UnixStream) -> io::Result<()> {
        let (beside, unit, leader) = (self.beside, self.unit, self.leader);
        self.program.carry(client, |times| match &unit {
            Some(unit) => end_unit(&beside, unit),
            None => end_session(&beside, leader, times > 5),
        })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_browser_for_who_has_said_no_other() {
        let home = tempfile::tempdir().unwrap();
        let user = User {
            id: 1000,
            group: 1000,
            name: "ana",
            home: home.path().to_str().unwrap(),
            shell: "/bin/sh",
        };
        let program = ["sh", "-c", "echo $BROWSER in $PWD"].map(str::to_owned);
        let run = by_ourselves(&user, "/usr", None, &[], &program);
        let said = || {
            let output = std::process::Command::new(&run[0])
                .args(&run[1..])
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .output()
                .unwrap();
            String::from_utf8(output.stdout).unwrap()
        };
        assert_eq!(said(), "xdg-open in /usr\n");
        std::fs::write(home.path().join(".profile"), "export BROWSER=lynx\n").unwrap();
        assert_eq!(said(), "lynx in /usr\n");
        let run = by_systemd("unit", &user, "/usr", None, None, &[], &program);
        assert!(run.contains(&"--setenv=BROWSER=xdg-open".to_owned()));
    }

    #[test]
    fn programs_know_the_desktop_where_there_is_one() {
        let user = User {
            id: 1000,
            group: 1000,
            name: "ana",
            home: "/home/ana",
            shell: "/bin/sh",
        };
        const WAYS: [&str; 2] = [
            "WAYLAND_DISPLAY=/run/hidecore/windows/wayland-0",
            "DISPLAY=:0",
        ];
        for there in 0..=2 {
            let desktop = [way_to_windows(), X11_SCREEN.to_owned()];
            let desktop = &desktop[..there];
            let ours = by_ourselves(&user, "/", None, desktop, &[]);
            let systemds = by_systemd("unit", &user, "/", None, None, desktop, &[]);
            for (number, way) in WAYS.iter().enumerate() {
                assert_eq!(ours.iter().any(|word| word == way), number < there);
                let set = systemds.contains(&format!("--setenv={way}"));
                assert_eq!(set, number < there);
            }
        }
    }

    #[test]
    fn programs_draw_by_themselves_where_nothing_else_does() {
        let machine = tempfile::tempdir().unwrap();
        let root = Root::at(machine.path()).unwrap();
        let desktop: Vec<_> = drawing(&root).into_iter().collect();
        assert_eq!(desktop, ["GSK_RENDERER=cairo"]);
        std::fs::create_dir_all(machine.path().join("dev/dri")).unwrap();
        assert_eq!(drawing(&root), None);

        let home = tempfile::tempdir().unwrap();
        let user = User {
            id: 1000,
            group: 1000,
            name: "ana",
            home: home.path().to_str().unwrap(),
            shell: "/bin/sh",
        };
        let program = ["sh", "-c", "echo $GSK_RENDERER"].map(str::to_owned);
        let run = by_ourselves(&user, "/", None, &desktop, &program);
        let said = || {
            let output = std::process::Command::new(&run[0])
                .args(&run[1..])
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .output()
                .unwrap();
            String::from_utf8(output.stdout).unwrap()
        };
        assert_eq!(said(), "cairo\n");
        std::fs::write(home.path().join(".profile"), "export GSK_RENDERER=ngl\n").unwrap();
        assert_eq!(said(), "ngl\n");
    }

    #[test]
    fn a_shell_hears_that_its_window_is_closed() {
        for id in [0, 1000] {
            let user = User {
                id,
                group: id,
                name: "ana",
                home: "/home/ana",
                shell: "/bin/bash",
            };
            let run = by_systemd(
                "unit",
                &user,
                "/",
                Some("xterm"),
                Some("/dev/pts/0"),
                &[],
                &[],
            );
            let shell = run.iter().position(|word| word == "--").unwrap();
            let asked = run
                .iter()
                .position(|word| word == "--property=SendSIGHUP=yes");
            assert!(asked.is_some_and(|asked| asked < shell), "{run:?}");
        }
    }

    #[test]
    fn the_session_of_a_process() {
        assert_eq!(session_of("12 (a) b) S 1 12 9 0 -1 4194560"), Some(9));
        assert_eq!(session_of("12 (sh) S"), None);
        assert_eq!(session_of(""), None);
    }
}
