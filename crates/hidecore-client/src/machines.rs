//! Linux machines (ADR 0023): made, started, stopped and deleted, and a
//! program in one with its input and output.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use hidecore_core::machine::{
    Choices, DISTROS, MAX_PIECE, Machine, NewMachine, Piece, Pieces, Progress, Session, Share,
    check_name, find,
};
use hidecore_core::protocol::{ClientMessage, ServerMessage};

use crate::control::Client;
use crate::socket::Socket;

/// The machines there are. It does not start the VM.
pub fn list(client: &mut Client) -> io::Result<Vec<Machine>> {
    match client.ask(&ClientMessage::Machines)? {
        ServerMessage::Machines { machines } => Ok(machines),
        _ => Err(unexpected()),
    }
}

/// What to make a machine called `name` with. `distro` is `ubuntu` or
/// `ubuntu:24.04`; without it the name says it, or it is the first there is.
pub fn new(
    name: &str,
    distro: Option<&str>,
    choices: Choices,
    home: &Path,
) -> io::Result<NewMachine> {
    check_name(name).map_err(io::Error::other)?;
    let (distro, release) = match distro {
        Some(asked) => find(asked).map_err(io::Error::other)?,
        // One called as a distribution is of that one, or of none.
        None if DISTROS.iter().any(|distro| distro.id == name) => {
            find(name).map_err(io::Error::other)?
        }
        None => find("ubuntu").map_err(io::Error::other)?,
    };
    let user = home.file_name().unwrap_or_default().to_string_lossy();
    Ok(NewMachine {
        name: name.to_owned(),
        distro: distro.id.to_owned(),
        release: release.to_owned(),
        user: user.into_owned(),
        zone: std::fs::read_link("/etc/localtime")
            .ok()
            .and_then(|file| zone_of(&file)),
        choices,
    })
}

/// A name for a new machine that none of `machines` has: `ubuntu`, `ubuntu-2`.
pub fn free_name(distro: &str, machines: &[Machine]) -> String {
    let taken = |name: &str| machines.iter().any(|machine| machine.name == name);
    std::iter::once(distro.to_owned())
        .chain((2..).map(|number| format!("{distro}-{number}")))
        .find(|name| !taken(name))
        .expect("there is always one more number")
}

/// `America/Sao_Paulo`, from the file that `/etc/localtime` is a link to.
fn zone_of(file: &Path) -> Option<String> {
    let (_, zone) = file.to_str()?.split_once("/zoneinfo/")?;
    Some(zone.to_owned())
}

/// A folder for a machine's own list, from `PATH` or `PATH:ro`: whole, as the
/// machine will have it at the same path.
pub fn share(text: &str, home: &Path) -> io::Result<Share> {
    let share = Share::parse(text);
    let path = match share.path.strip_prefix('~') {
        // Joined with nothing, a path gets a slash at its end.
        Some("" | "/") => home.to_owned(),
        Some(rest) if rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => PathBuf::from(&share.path),
    };
    let path = std::path::absolute(path)?;
    if !path.is_dir() {
        return Err(io::Error::other(format!("no folder {}", path.display())));
    }
    Ok(Share {
        path: path.to_string_lossy().into_owned(),
        ..share
    })
}

/// Makes a machine and tells how it goes. Ending the connection gives it up:
/// see [`Client::stopper`].
pub fn create(
    client: &mut Client,
    machine: NewMachine,
    mut tell: impl FnMut(Progress),
) -> io::Result<()> {
    let mut answer = client.ask(&ClientMessage::NewMachine { machine })?;
    loop {
        match answer {
            ServerMessage::Progress {
                progress: Progress::Done,
            } => return Ok(()),
            ServerMessage::Progress {
                progress: Progress::Failed { message },
            } => return Err(io::Error::other(message)),
            ServerMessage::Progress { progress } => tell(progress),
            _ => return Err(unexpected()),
        }
        answer = client.next()?;
    }
}

/// Starts, stops or deletes: `message` is one that is answered when done.
fn done(client: &mut Client, message: &ClientMessage) -> io::Result<()> {
    match client.ask(message)? {
        ServerMessage::Done => Ok(()),
        _ => Err(unexpected()),
    }
}

pub fn start(client: &mut Client, name: &str) -> io::Result<()> {
    let name = name.to_owned();
    done(client, &ClientMessage::StartMachine { name })
}

pub fn stop(client: &mut Client, name: &str) -> io::Result<()> {
    let name = name.to_owned();
    done(client, &ClientMessage::StopMachine { name })
}

/// Changes what was chosen for a machine.
pub fn choose(client: &mut Client, name: &str, choices: Choices) -> io::Result<()> {
    let name = name.to_owned();
    done(client, &ClientMessage::SetMachine { name, choices })
}

pub fn delete(client: &mut Client, name: &str) -> io::Result<()> {
    let name = name.to_owned();
    done(client, &ClientMessage::DeleteMachine { name })
}

fn unexpected() -> io::Error {
    io::Error::other("the daemon answered something else")
}

/// A program that runs in a machine.
pub struct Running {
    stream: Socket,
    pieces: Pieces,
}

/// Its input, for another thread.
pub struct Sender(Mutex<Socket>);

impl Running {
    /// Starts it, and the machine first if it does not run.
    pub fn begin(mut client: Client, session: Session) -> io::Result<Self> {
        done(&mut client, &ClientMessage::Session { session })?;
        let mut pieces = Pieces::default();
        pieces.push(&client.take_early());
        Ok(Self {
            stream: client.stream,
            pieces,
        })
    }

    pub fn sender(&self) -> io::Result<Sender> {
        self.stream
            .try_clone()
            .map(|stream| Sender(Mutex::new(stream)))
    }

    /// Passes on what the program says until it ends, and returns its exit
    /// code.
    pub fn carry(mut self, output: &mut dyn Write, errors: &mut dyn Write) -> io::Result<i32> {
        let mut buffer = vec![0; MAX_PIECE];
        loop {
            while let Some(piece) = self.pieces.next_piece().map_err(io::Error::other)? {
                let (to, bytes): (&mut dyn Write, _) = match piece {
                    Piece::Output(bytes) => (&mut *output, bytes),
                    Piece::Errors(bytes) => (&mut *errors, bytes),
                    Piece::Exit(code) => return Ok(code),
                    Piece::Input(_) | Piece::Resize(_) => return Err(unexpected()),
                };
                to.write_all(&bytes)?;
                to.flush()?;
            }
            match self.stream.read(&mut buffer) {
                Ok(0) => return Err(io::Error::other("the machine stopped")),
                Ok(read) => self.pieces.push(&buffer[..read]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }
}

impl Sender {
    pub fn send(&self, piece: &Piece) -> io::Result<()> {
        let mut stream = self.0.lock().expect("never poisoned");
        stream.write_all(&piece.encode())
    }

    /// Passes `input` on until it ends.
    pub fn carry(&self, mut input: impl Read) -> io::Result<()> {
        let mut buffer = vec![0; MAX_PIECE];
        loop {
            let read = match input.read(&mut buffer) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                read => read?,
            };
            // An empty piece is the end.
            self.send(&Piece::Input(buffer[..read].to_vec()))?;
            if read == 0 {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_machine_from_little() {
        let home = Path::new("/Users/ana");
        let made = |name, distro| new(name, distro, Choices::default(), home);
        let machine = made("ubuntu", None).unwrap();
        assert_eq!((&*machine.distro, &*machine.user), ("ubuntu", "ana"));
        let machine = made("work", Some("ubuntu:24.04")).unwrap();
        assert_eq!((&*machine.name, &*machine.release), ("work", "24.04"));
        assert_eq!(made("work", None).unwrap().distro, "ubuntu");
        let alpine = made("alpine", None).unwrap();
        assert_eq!((&*alpine.distro, &*alpine.release), ("alpine", "3.25"));
        // Never another in its place, where there are none of it.
        let arch = made("arch", None);
        assert!(arch.is_ok_and(|arch| arch.distro == "arch") || cfg!(target_arch = "aarch64"));
        assert!(made("Work", None).is_err());
        assert!(made("work", Some("beos")).is_err());
    }

    #[test]
    fn zones_of_both_systems() {
        let zone = |file: &str| zone_of(Path::new(file));
        let mac = zone("/var/db/timezone/zoneinfo/America/Sao_Paulo");
        assert_eq!(mac.as_deref(), Some("America/Sao_Paulo"));
        assert_eq!(zone("/usr/share/zoneinfo/UTC").as_deref(), Some("UTC"));
        assert_eq!(zone("/etc/other"), None);
    }

    #[test]
    fn shares_are_whole_paths() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("Git")).unwrap();
        let got = share("~/Git:ro", home.path()).unwrap();
        assert_eq!(got.path, home.path().join("Git").to_str().unwrap());
        assert!(got.read_only);
        assert!(share("~/Nothing", home.path()).is_err());
        let whole = share("~", home.path()).unwrap();
        assert_eq!(whole.path, home.path().to_str().unwrap());
    }

    #[test]
    fn a_name_nobody_has() {
        assert_eq!(free_name("ubuntu", &[]), "ubuntu");
        let mut machines = Vec::new();
        for expected in ["alpine", "alpine-2", "alpine-3"] {
            let name = free_name("alpine", &machines);
            assert_eq!(name, expected);
            machines.push(Machine {
                name,
                distro: "alpine".into(),
                release: "3.25".into(),
                running: false,
                ports: Vec::new(),
                shells: 0,
                left: Vec::new(),
                rest: Default::default(),
                choices: Choices::default(),
                ssh: Default::default(),
            });
        }
    }
}
