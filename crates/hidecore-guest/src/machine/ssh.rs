//! SSH to a machine, without a port that listens (ADR 0023, 6). For each
//! connection the machine's own `sshd` is started, with the connection as its
//! input and output.
//!
//! The keys are in a folder that the machine finds at [`KEYS`]. The agent fills
//! it before the machine starts and never again: from then on the machine's root
//! could put a link in the place of a file there.

use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, chown};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use hidecore_core::machine::Ssh;
use hidecore_guest::root::Root;
use hidecore_guest::users::{USER, user_in};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use rustix::net::RecvFlags;
use rustix::time::Timespec;
use ssh_key::getrandom::SysRng;
use ssh_key::rand_core::UnwrapErr;
use ssh_key::{Algorithm, LineEnding, PrivateKey};

use super::Machines;
use super::launch::Beside;
use super::session::Open;
use super::system::Init;
use crate::reaper::{Exit, reaper};
use hidecore_guest::ids::Ids;

/// Where a machine has the keys.
pub const KEYS: &str = "/run/hidecore/ssh";

/// Every distribution has it here, some by a link.
const SERVER: &str = "/usr/sbin/sshd";

/// How long a server has for its first words.
const FIRST_WORDS: Duration = Duration::from_secs(30);

/// What `ssh` has to know of the machine in the folder `place`.
pub fn of(place: &Path) -> io::Result<Ssh> {
    let passwd = Root::at(&place.join("root"))?.read("/etc/passwd")?;
    let host_key = host_key(place)?.public_key().to_openssh();
    Ok(Ssh {
        user: user_in(&passwd, USER).map_or_else(String::new, |user| user.name.to_owned()),
        host_key: host_key.map_err(io::Error::other)?,
    })
}

/// A machine's host key, made the first time. It is beside the machine's files,
/// not among them: what the machine does with its own never changes this one.
fn host_key(place: &Path) -> io::Result<PrivateKey> {
    let file = place.join("ssh_host_ed25519_key");
    match fs::read(&file) {
        Ok(text) => return PrivateKey::from_openssh(text).map_err(io::Error::other),
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        Err(_) => {}
    }
    let key = PrivateKey::random(&mut UnwrapErr(SysRng), Algorithm::Ed25519);
    let key = key.map_err(io::Error::other)?;
    let new = place.join("ssh_host_ed25519_key.new");
    let _ = fs::remove_file(&new);
    write_private(&new, &key)?;
    fs::rename(&new, &file)?;
    Ok(key)
}

fn write_private(file: &Path, key: &PrivateKey) -> io::Result<()> {
    let text = key.to_openssh(LineEnding::LF).map_err(io::Error::other)?;
    let mut options = fs::OpenOptions::new();
    let mut file = options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

/// Puts the keys where the machine in `place` finds them when it starts.
pub fn prepare(place: &Path, state: &Path, ids: &Ids, key: Option<&str>) -> io::Result<()> {
    let folder = state.join("ssh");
    fs::create_dir_all(&folder)?;
    let host = folder.join("host_key");
    write_private(&host, &host_key(place)?)?;
    let users = folder.join("authorized_keys");
    fs::write(
        &users,
        key.map(|key| format!("{key}\n")).unwrap_or_default(),
    )?;
    fs::set_permissions(&users, fs::Permissions::from_mode(0o644))?;
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755))?;
    // The server takes only what is its root's.
    let root = ids.outside(0);
    for path in [&host, &users, &folder] {
        chown(path, Some(root), Some(root))?;
    }
    Ok(())
}

/// A server that has begun to speak.
pub struct Server {
    /// Counts it as a session.
    _open: Open,
    exit: mpsc::Receiver<Exit>,
    errors: JoinHandle<String>,
}

impl Server {
    /// Waits for its end, and returns what it said about it.
    pub fn end(self) -> String {
        let _ = self.exit.recv();
        self.errors.join().unwrap_or_default()
    }
}

impl Machines {
    /// Starts an SSH server in a machine that runs. Returns its connection once
    /// it has said something, which it does first.
    pub fn ssh(self: &Arc<Self>, name: &str) -> io::Result<(UnixStream, Server)> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let open = Open::new(self, name)?;
        let (pid, _, init) = self.running(name)?;
        if !Root::at(&PathBuf::from(format!("/proc/{pid}/root")))?.has(SERVER) {
            return Err(io::Error::other(format!(
                "{name} has no SSH server: install OpenSSH's in it"
            )));
        }
        let id = format!("ssh-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        let mut run = Vec::new();
        if init == Init::Systemd {
            run = by_systemd(&id);
        }
        run.extend(server("-i"));
        let beside = Beside {
            machine: name.to_owned(),
            pid,
            group: id,
            terminal: false,
        };
        let (ours, theirs) = UnixStream::pair()?;
        let mut command = beside.command(&run);
        command
            .stdin(OwnedFd::from(theirs.try_clone()?))
            .stdout(OwnedFd::from(theirs))
            .stderr(Stdio::piped());
        let mut spawned = reaper().spawn(&mut command)?;
        // It keeps its end of the connection until then.
        drop(command);
        let errors = spawned.stderr.take().expect("a pipe");
        let server = Server {
            _open: open,
            exit: spawned.exit,
            errors: std::thread::spawn(move || first_of(errors)),
        };
        if speaks(&ours)? {
            return Ok((ours, server));
        }
        drop(ours);
        let mut said = server.end();
        if said.trim().is_empty() {
            // It told the machine's log. Asked about its configuration, it
            // answers us.
            said = asked(&beside)?;
        }
        Err(io::Error::other(format!(
            "the SSH server in {name} did not start: {}",
            said.trim()
        )))
    }
}

/// The unit that a server is, as the distributions' own for one connection.
fn by_systemd(id: &str) -> Vec<String> {
    let mut run: Vec<_> = [
        "systemd-run",
        "--quiet",
        "--wait",
        "--collect",
        "--pipe",
        "--service-type=exec",
        "--description=hidecore ssh",
        // What a session leaves running stays, as with any SSH server.
        "--property=KillMode=process",
        // Debian's server wants this folder, which the unit it comes with makes.
        "--property=RuntimeDirectory=sshd",
        "--property=RuntimeDirectoryPreserve=yes",
    ]
    .map(str::to_owned)
    .to_vec();
    run.push(format!("--unit=hidecore-{id}.service"));
    run.push("--".to_owned());
    run
}

/// The server, with the machine's own configuration but for what opens it to
/// this host, and to its editors.
fn server(what: &str) -> Vec<String> {
    let mut run = vec![SERVER.to_owned(), what.to_owned()];
    for option in [
        format!("HostKey={KEYS}/host_key"),
        format!("AuthorizedKeysFile=.ssh/authorized_keys {KEYS}/authorized_keys"),
        "PubkeyAuthentication=yes".to_owned(),
        // Nobody has one to type.
        "PasswordAuthentication=no".to_owned(),
        "KbdInteractiveAuthentication=no".to_owned(),
        // Off in Alpine.
        "AllowTcpForwarding=yes".to_owned(),
        "AllowStreamLocalForwarding=yes".to_owned(),
        "AllowAgentForwarding=yes".to_owned(),
        // An editor has a session for each terminal and task, all in one
        // connection. Beyond the usual ten, OpenSSH's client makes another
        // connection; those that editors bring along fail.
        "MaxSessions=1000".to_owned(),
    ] {
        run.extend(["-o".to_owned(), option]);
    }
    run
}

/// What a server has against its configuration.
fn asked(beside: &Beside) -> io::Result<String> {
    let mut command = beside.command(&server("-t"));
    command.stdin(Stdio::null()).stderr(Stdio::piped());
    let mut spawned = reaper().spawn(&mut command)?;
    let said = first_of(spawned.stderr.take().expect("a pipe"));
    let _ = spawned.exit.recv();
    Ok(said)
}

/// Waits for the first words, which stay to be read. Without any it has ended.
fn speaks(connection: &UnixStream) -> io::Result<bool> {
    let begin = Instant::now();
    let wait = Timespec {
        tv_sec: 1,
        tv_nsec: 0,
    };
    while begin.elapsed() < FIRST_WORDS {
        match poll(
            &mut [PollFd::new(&connection.as_fd(), PollFlags::IN)],
            Some(&wait),
        ) {
            Ok(0) | Err(Errno::INTR) => continue,
            Ok(_) => {}
            Err(error) => return Err(error.into()),
        }
        let mut byte = [0];
        let (read, _) = rustix::net::recv(connection, &mut byte, RecvFlags::PEEK)?;
        return Ok(read > 0);
    }
    Err(io::ErrorKind::TimedOut.into())
}

/// Reads all, and keeps the beginning.
fn first_of(mut errors: impl Read) -> String {
    let mut first = Vec::new();
    let _ = errors.by_ref().take(4096).read_to_end(&mut first);
    let _ = io::copy(&mut errors, &mut io::sink());
    String::from_utf8_lossy(&first).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_key_is_made_once() {
        let folder = tempfile::tempdir().unwrap();
        let key = |place: &Path| host_key(place).unwrap().public_key().to_openssh().unwrap();
        let first = key(folder.path());
        assert!(first.starts_with("ssh-ed25519 AAAA"), "{first}");
        assert_eq!(key(folder.path()), first);
        let file = folder.path().join("ssh_host_ed25519_key");
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let other = tempfile::tempdir().unwrap();
        assert_ne!(key(other.path()), first);
    }

    #[test]
    fn a_server_speaks_or_ends() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        theirs.write_all(b"SSH-2.0-x\r\n").unwrap();
        assert!(speaks(&ours).unwrap());
        let mut all = [0; 11];
        (&ours).read_exact(&mut all).unwrap();
        assert_eq!(&all, b"SSH-2.0-x\r\n");
        drop(theirs);
        assert!(!speaks(&ours).unwrap());
    }
}
