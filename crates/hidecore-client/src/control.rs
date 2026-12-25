//! The daemon's control socket, from the client's side: blocking, one
//! request at a time ([`hidecore_core::protocol`]).

use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;

use hidecore_core::machine::Progress;
use hidecore_core::model::Status;
use hidecore_core::protocol::{
    ClientMessage, FrameDecoder, PROTOCOL_VERSION, ServerMessage, encode,
};
use hidecore_platform::ipc::BlockingStream as Socket;

use crate::docker::Stopper;

pub(crate) fn unexpected() -> io::Error {
    io::Error::other("the daemon answered something else")
}

pub struct Client {
    /// Something else than requests goes here once one made it so.
    pub(crate) stream: Socket,
    decoder: FrameDecoder,
    /// The daemon's name and version, from its hello.
    pub server: String,
}

impl Client {
    /// Connects and says hello. `None` when no daemon answers, nor one that ends just then:
    /// a daemon that stays answers each hello, if only to refuse it.
    pub fn connect(socket: &Path) -> io::Result<Option<Self>> {
        let stream = match Socket::connect(socket) {
            Ok(stream) => stream,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let mut client = Self {
            stream,
            decoder: FrameDecoder::new(),
            server: String::new(),
        };
        let hello = ClientMessage::Hello {
            version: PROTOCOL_VERSION,
            client: format!("hidecore {}", env!("CARGO_PKG_VERSION")),
        };
        match client.ask(&hello) {
            Ok(ServerMessage::Hello { server, .. }) => client.server = server,
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionReset
                        | io::ErrorKind::BrokenPipe
                        | io::ErrorKind::UnexpectedEof
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
        Ok(Some(client))
    }

    /// Whether a daemon of this very version answers. An older one may
    /// refuse this protocol's hello: not current either.
    pub fn is_current(socket: &Path) -> bool {
        let ours = concat!("hidecored ", env!("CARGO_PKG_VERSION"));
        Self::connect(socket)
            .ok()
            .flatten()
            .is_some_and(|client| client.server == ours)
    }

    /// The version of the daemon that answers.
    pub fn version(&self) -> &str {
        self.server
            .strip_prefix("hidecored ")
            .unwrap_or(&self.server)
    }

    /// What to say of a daemon from before an update that is asked for something new.
    pub fn outdated(version: &str) -> Option<io::Error> {
        let ours = env!("CARGO_PKG_VERSION");
        (version != ours).then(|| {
            io::Error::other(format!(
                "hideCore {version} is still running, and this is {ours}. Quit hideCore and \
                 open it again: then the new one runs, and can do this"
            ))
        })
    }

    /// Waits up to `timeout` for a daemon that is starting.
    pub fn wait(socket: &Path, timeout: Duration) -> io::Result<Self> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if let Some(client) = Self::connect(socket)? {
                return Ok(client);
            }
            if std::time::Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the daemon did not answer: see `hidecore logs`",
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Sends a request and returns the reply; an error reply is an error.
    pub fn ask(&mut self, message: &ClientMessage) -> io::Result<ServerMessage> {
        let frame = encode(message).map_err(io::Error::other)?;
        self.stream.write_all(&frame)?;
        self.next_message()
    }

    /// Asks for something that is answered once it is done.
    pub(crate) fn done(&mut self, message: &ClientMessage) -> io::Result<()> {
        match self.ask(message)? {
            ServerMessage::Done => Ok(()),
            _ => Err(unexpected()),
        }
    }

    /// The same, for what takes long and tells how it goes.
    pub(crate) fn follow(
        &mut self,
        message: &ClientMessage,
        mut tell: impl FnMut(Progress),
    ) -> io::Result<()> {
        let mut answer = self.ask(message)?;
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
            answer = self.next_message()?;
        }
    }

    /// Asks to be told the engine's state, now and whenever it changes.
    /// [`Self::next_status`] waits for each; nothing else can be asked on
    /// this connection. It does not keep the VM awake.
    pub fn watch(&mut self) -> io::Result<()> {
        let frame = encode(&ClientMessage::Watch).map_err(io::Error::other)?;
        self.stream.write_all(&frame)
    }

    /// Ends the connection from another thread.
    pub fn stopper(&self) -> io::Result<Stopper> {
        self.stream.try_clone().map(Stopper)
    }

    /// How the engine and all that is with it are now.
    pub fn status(&mut self) -> io::Result<Status> {
        match self.ask(&ClientMessage::Status)? {
            ServerMessage::Status(status) => Ok(*status),
            _ => Err(unexpected()),
        }
    }

    pub fn next_status(&mut self) -> io::Result<Status> {
        match self.next_message()? {
            ServerMessage::Status(status) => Ok(*status),
            _ => Err(unexpected()),
        }
    }

    /// What already came of what a connection carries after its frames.
    pub(crate) fn take_early(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.decoder).into_remaining()
    }

    /// The daemon's next message; an error message is an error.
    pub fn next_message(&mut self) -> io::Result<ServerMessage> {
        let mut buffer = [0; 16 * 1024];
        loop {
            if let Some(reply) = self
                .decoder
                .next_message::<ServerMessage>()
                .map_err(io::Error::other)?
            {
                return match reply {
                    ServerMessage::Error { message } => Err(io::Error::other(message)),
                    reply => Ok(reply),
                };
            }
            let read = self.stream.read(&mut buffer)?;
            if read == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.decoder.push(&buffer[..read]);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::net::UnixListener;

    use super::*;

    #[test]
    fn a_daemon_that_ends_before_its_hello_does_not_run() {
        let home = tempfile::tempdir().unwrap();
        let socket = home.path().join("socket");
        let listener = UnixListener::bind(&socket).unwrap();
        // It ends with the hello unread, which resets the connection on Linux, and after it.
        for reads in [false, true] {
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let (mut client, _) = listener.accept().unwrap();
                    if reads {
                        assert!(client.read(&mut [0; 4096]).unwrap() > 0);
                    }
                });
                assert!(Client::connect(&socket).unwrap().is_none());
            });
        }
    }

    #[test]
    fn a_daemon_that_refuses_the_hello_runs() {
        let home = tempfile::tempdir().unwrap();
        let socket = home.path().join("socket");
        let listener = UnixListener::bind(&socket).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let (mut client, _) = listener.accept().unwrap();
                assert!(client.read(&mut [0; 4096]).unwrap() > 0);
                let message = "another protocol".into();
                let refusal = encode(&ServerMessage::Error { message }).unwrap();
                client.write_all(&refusal).unwrap();
            });
            let error = Client::connect(&socket).err().expect("it runs");
            assert_eq!(error.to_string(), "another protocol");
        });
    }
}
