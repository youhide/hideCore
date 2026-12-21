//! The daemon's control socket, from the client's side: blocking, one
//! request at a time ([`hidecore_core::protocol`]).

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use hidecore_core::protocol::{
    ClientMessage, FrameDecoder, PROTOCOL_VERSION, ServerMessage, encode,
};

pub struct Client {
    stream: UnixStream,
    decoder: FrameDecoder,
    /// The daemon's name and version, from its hello.
    pub server: String,
}

impl Client {
    /// Connects and says hello. `None` when no daemon answers.
    pub fn connect(socket: &Path) -> io::Result<Option<Self>> {
        let stream = match UnixStream::connect(socket) {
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
        if let ServerMessage::Hello { server, .. } = client.ask(&hello)? {
            client.server = server;
        }
        Ok(Some(client))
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
