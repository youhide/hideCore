//! A Docker on another computer, through the user's own `ssh` (ADR 0039).
//!
//! One `ssh` for each engine carries everything: it finds the engine's socket over there,
//! forwards it to one in a folder of the user's alone, and ends with this program. hideCore
//! keeps no key and no password, writes nothing in `~/.ssh`, and listens on no network.
//! What `ssh` asks, the user answers, in hideCore's window or in a terminal. A server that it
//! does not know is always asked about, whatever the user's settings say.

use std::fmt;
use std::io;
use std::path::PathBuf;

use hidecore_core::paths::Paths;

mod desk;
mod keep;
mod lines;
mod program;
mod question;
mod tunnel;
#[cfg(all(test, target_os = "linux"))]
#[path = "remote/tests.rs"]
mod with_a_server;

pub use desk::help;
pub use keep::{Ending, Remote};
pub use question::{About, Answer, Key, LONGEST, Question};
pub(crate) use tunnel::Place;

/// Where the files of connections are, among them the sockets that lead to other computers.
/// Where the system has a folder for that, it is there: on Linux a socket in the user's home
/// answers in a container that was given it. On macOS none does.
pub fn folder(paths: &Paths) -> PathBuf {
    #[cfg(target_os = "linux")]
    if let Some(run) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
        && run.is_absolute()
        && run.is_dir()
    {
        return run.join("hidecore-remote");
    }
    paths.run_dir.join("remote")
}

/// Another computer, as `ssh://ana@server:22/path/of/docker.sock` tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    pub user: Option<String>,
    /// Its name or its address, or what `~/.ssh/config` calls it.
    pub host: String,
    pub port: Option<u16>,
    /// The engine's, if it is not where one usually is.
    pub socket: Option<String>,
}

impl Address {
    /// As a Docker context has it. Such a context may be somebody else's work, so what
    /// `ssh` or a shell could take for something else is refused.
    pub fn parse(text: &str) -> Result<Self, &'static str> {
        let rest = text
            .strip_prefix("ssh://")
            .ok_or("it does not begin with ssh://")?;
        let (server, socket) = match rest.find('/') {
            Some(at) => (&rest[..at], Some(&rest[at..]).filter(|path| *path != "/")),
            None => (rest, None),
        };
        let (user, server) = match server.rsplit_once('@') {
            Some((user, server)) => (Some(user), server),
            None => (None, server),
        };
        if user.is_some_and(|user| user.contains(':')) {
            return Err("a password does not belong in an address");
        }
        let (host, port) = match server.strip_prefix('[') {
            Some(rest) => {
                let (host, port) = rest.split_once(']').ok_or("its host is not right")?;
                if !host
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'))
                {
                    return Err("its host is not right");
                }
                match port {
                    "" => (host, None),
                    port => (
                        host,
                        Some(port.strip_prefix(':').ok_or("its port is not right")?),
                    ),
                }
            }
            None => match server.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (server, None),
            },
        };
        let port = match port.map(str::parse) {
            Some(Ok(port @ 1..)) => Some(port),
            Some(_) => return Err("its port is not right"),
            None => None,
        };
        let host_is_right = begins_well(host)
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'));
        if !host_is_right {
            return Err("its host is not right");
        }
        let user_is_right = |user: &str| {
            begins_well(user)
                && user.chars().all(|c| {
                    c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+' | '@' | '\\')
                })
        };
        if !user.is_none_or(user_is_right) {
            return Err("its user is not right");
        }
        if !socket.is_none_or(is_plain_path) {
            return Err("its path is not right");
        }
        Ok(Self {
            user: user.map(str::to_owned),
            host: host.to_owned(),
            port,
            socket: socket.map(str::to_owned),
        })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// What `ssh` is given for it. Nothing in it is taken for an option.
    pub fn arguments(&self) -> Vec<String> {
        let mut arguments = Vec::new();
        if let Some(port) = self.port {
            arguments.extend(["-p".to_owned(), port.to_string()]);
        }
        if let Some(user) = &self.user {
            arguments.extend(["-l".to_owned(), user.clone()]);
        }
        arguments.extend(["--".to_owned(), self.host.clone()]);
        arguments
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("ssh://")?;
        if let Some(user) = &self.user {
            write!(f, "{user}@")?;
        }
        match self.host.contains(':') {
            true => write!(f, "[{}]", self.host)?,
            false => f.write_str(&self.host)?,
        }
        if let Some(port) = self.port {
            write!(f, ":{port}")?;
        }
        f.write_str(self.socket.as_deref().unwrap_or_default())
    }
}

/// One that nobody guesses.
fn word() -> io::Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Not empty, and no option.
fn begins_well(word: &str) -> bool {
    !word.is_empty() && !word.starts_with('-')
}

/// Whether a path means the same to a shell, and to `ssh`, which puts variables of this
/// computer into the paths that it forwards.
fn is_plain_path(path: &str) -> bool {
    path.starts_with('/')
        && path.len() < 100
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_' | '+' | '@'))
}

/// How it is with the connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Connecting,
    /// `ssh` needs an answer to go on.
    Asking(Question),
    /// Docker answers.
    Connected,
    /// It cannot be reached. That is tried again by itself.
    Away(String),
    /// Nothing changes until the user does something about it.
    Stuck(Stuck),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stuck {
    /// `ssh` has no key of that server, or of one on the way to it.
    Unknown,
    /// The server has another key than the one `ssh` has. Somebody may be in between.
    Changed(String),
    /// The server does not let the user in.
    Refused(String),
    /// The user gave up what was asked.
    Closed,
    /// Something will be asked, so that waits until the user connects. With why the last
    /// connection ended, if there was one.
    Asks(Option<String>),
    /// The same, and it would be at every login, of which one is not enough here.
    AsksEachTime,
    /// The server has no `docker` command, which it needs here.
    NoCommand,
    /// There is a socket, and the user may not open it.
    Denied(String),
    /// The server is there, and no Docker.
    NoDocker,
    Other(String),
}

impl Stuck {
    /// Whether `ssh` in a terminal can ask what it has to ask.
    pub fn is_for_a_terminal(&self) -> bool {
        matches!(
            self,
            Self::Unknown | Self::Refused(_) | Self::Closed | Self::Asks(_)
        )
    }
}

impl fmt::Display for Stuck {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Unknown => f.write_str(
                "SSH does not know this computer yet, and its key was not accepted. Compare it \
                 with the server's own, and say yes to it here or in a terminal.",
            ),
            Self::Changed(said) => write!(
                f,
                "This computer has another key than the last time. It may have been installed \
                 again, or somebody may be in between. hideCore does not connect until SSH \
                 trusts it. SSH says: {said}"
            ),
            Self::Refused(said) => {
                write!(f, "The server did not let SSH in. SSH says: {said}")
            }
            Self::Closed => f.write_str("What SSH asked was closed without an answer."),
            Self::Asks(ended) => {
                if let Some(why) = ended.as_ref().filter(|why| !why.is_empty()) {
                    write!(f, "{why} ")?;
                }
                f.write_str(
                    "SSH has something to ask before it connects, so hideCore waits for you.",
                )
            }
            Self::AsksEachTime => f.write_str(
                "SSH asks for something at each login to this computer, and on Windows hideCore \
                 needs several. Have it use a key that asks nothing, or give the key to \
                 Windows' SSH agent with ssh-add.",
            ),
            Self::NoCommand => f.write_str(
                "On Windows hideCore needs the docker command on the server, and SSH finds none \
                 there.",
            ),
            Self::Denied(path) => write!(
                f,
                "Docker is there, and the user of this connection may not use it ({path})."
            ),
            Self::NoDocker => f.write_str("No Docker or Podman runs there for this user."),
            Self::Other(why) => f.write_str(why),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_read_as_docker_writes_them() {
        for text in [
            "ssh://server",
            "ssh://ana@server",
            "ssh://ana@server.example.com:2222/run/user/1000/docker.sock",
            "ssh://ana@[2001:db8::1]:22",
            r"ssh://CORP\ana@build-1",
        ] {
            assert_eq!(Address::parse(text).unwrap().to_string(), text);
        }
        assert_eq!(Address::parse("ssh://server/").unwrap().socket, None);
        let far = Address::parse("ssh://ana@server:2222").unwrap();
        assert_eq!(far.arguments(), ["-p", "2222", "-l", "ana", "--", "server"]);
    }

    #[test]
    fn an_address_cannot_be_something_else() {
        for text in [
            "tcp://server:2375",
            "ssh://",
            "ssh://-oProxyCommand=touch",
            "ssh://ana:secret@server",
            "ssh://-l@server",
            "ssh://server;touch",
            "ssh://$(touch)",
            "ssh://server:0",
            "ssh://server:99999",
            "ssh://server:",
            "ssh://[::1",
            "ssh://[::1]x",
            "ssh://ana@server?x=1",
            "ssh://server/run/${HOME}/docker.sock",
            "ssh://server/run/a:/b",
            "ssh://server/%h",
            "ssh://ser\u{202e}ver",
        ] {
            assert!(Address::parse(text).is_err(), "{text}");
        }
    }
}
