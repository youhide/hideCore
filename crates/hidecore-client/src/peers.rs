//! The daemon's socket for other computers, from the client's side: blocking, one request at a
//! time ([`hidecore_core::peers`]). The command line and the app use it.

use std::io::{self, Read, Write};
use std::path::Path;

use hidecore_core::machine::Progress;
use hidecore_core::paths::Paths;
use hidecore_core::peers::{Id, Now, Page, PageRequest, PeerReply, PeerRequest, Side};
use hidecore_core::protocol::{FrameDecoder, PROTOCOL_VERSION, encode};
use hidecore_platform::ipc::BlockingStream as Socket;
use serde::Serialize;

use crate::control::unexpected;
use crate::docker::Stopper;

/// Why there is no socket at all, on Linux.
pub const NO_FOLDER: &str = "Other computers need XDG_RUNTIME_DIR, the folder of a login.";

pub struct Client {
    stream: Socket,
    decoder: FrameDecoder,
}

impl Client {
    /// Connects and says hello. `None` when no daemon answers.
    pub fn connect(paths: &Paths) -> io::Result<Option<Self>> {
        let socket = paths
            .peers_socket()
            .ok_or_else(|| io::Error::other(NO_FOLDER))?;
        Self::connect_to(&socket)
    }

    /// The same, for the daemon whose socket is there.
    pub fn connect_to(socket: &Path) -> io::Result<Option<Self>> {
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
        };
        client.send(&PeerRequest::Hello {
            version: PROTOCOL_VERSION,
            client: format!("hidecore {}", env!("CARGO_PKG_VERSION")),
        })?;
        match client.next()? {
            PeerReply::Hello { .. } => Ok(Some(client)),
            _ => Err(unexpected()),
        }
    }

    fn send(&mut self, message: &impl Serialize) -> io::Result<()> {
        let frame = encode(message).map_err(io::Error::other)?;
        self.stream.write_all(&frame)
    }

    /// The daemon's next message; an error message is an error.
    fn next(&mut self) -> io::Result<PeerReply> {
        let mut buffer = [0; 16 * 1024];
        loop {
            let reply = self
                .decoder
                .next_message::<PeerReply>()
                .map_err(io::Error::other)?;
            if let Some(reply) = reply {
                return match reply {
                    PeerReply::Error { message } => Err(io::Error::other(message)),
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

    fn done(&mut self, request: &PeerRequest) -> io::Result<()> {
        self.send(request)?;
        match self.next()? {
            PeerReply::Done => Ok(()),
            _ => Err(unexpected()),
        }
    }

    /// How it all is now.
    pub fn look(&mut self) -> io::Result<Now> {
        self.send(&PeerRequest::Look)?;
        match self.next()? {
            PeerReply::Now { now } => Ok(now),
            _ => Err(unexpected()),
        }
    }

    /// Asks to be told how it is, now and at each change. [`Self::next_now`] waits for each;
    /// nothing else can be asked on this connection.
    pub fn watch(&mut self) -> io::Result<()> {
        self.send(&PeerRequest::Watch)
    }

    pub fn next_now(&mut self) -> io::Result<Now> {
        match self.next()? {
            PeerReply::Now { now } => Ok(now),
            _ => Err(unexpected()),
        }
    }

    /// Ends the connection from another thread.
    pub fn stopper(&self) -> io::Result<Stopper> {
        self.stream.try_clone().map(Stopper)
    }

    /// Turns one side on. `tell` hears how what is downloaded comes.
    pub fn turn_on(&mut self, side: Side, mut tell: impl FnMut(Progress)) -> io::Result<()> {
        self.send(&PeerRequest::TurnOn { side })?;
        loop {
            match self.next()? {
                PeerReply::Progress { progress } => tell(progress),
                PeerReply::Done => return Ok(()),
                _ => return Err(unexpected()),
            }
        }
    }

    pub fn turn_off(&mut self, side: Side) -> io::Result<()> {
        self.done(&PeerRequest::TurnOff { side })
    }

    pub fn remove(&mut self, id: Id) -> io::Result<()> {
        self.done(&PeerRequest::Remove { id })
    }

    pub fn private_networks(&mut self, id: Id, reach: bool) -> io::Result<()> {
        self.done(&PeerRequest::PrivateNetworks { id, reach })
    }

    pub fn address(&mut self, id: Id, address: Option<String>) -> io::Result<()> {
        self.done(&PeerRequest::Address { id, address })
    }

    pub fn builds_go(&mut self, to: Option<Id>) -> io::Result<()> {
        self.done(&PeerRequest::BuildsGo { to })
    }

    pub fn empty(&mut self, id: Option<Id>) -> io::Result<()> {
        self.done(&PeerRequest::Empty { id })
    }

    pub fn new_key(&mut self) -> io::Result<()> {
        self.done(&PeerRequest::NewKey)
    }

    /// Opens the pairing page of one side. It is open for as long as this connection, and
    /// nothing else can be asked on it.
    pub fn pair(&mut self, side: Side) -> io::Result<()> {
        self.send(&PeerRequest::Pair { side })
    }

    pub fn next_page(&mut self) -> io::Result<Page> {
        match self.next()? {
            PeerReply::Page { page } => Ok(page),
            _ => Err(unexpected()),
        }
    }

    /// Calls the computer at `address`, from the page of the sender's side.
    pub fn call(&mut self, address: String) -> io::Result<()> {
        self.send(&PageRequest::Call { address })
    }

    /// What the user says of the digits.
    pub fn answer(&mut self, same: bool) -> io::Result<()> {
        self.send(&PageRequest::Answer { same })
    }
}
