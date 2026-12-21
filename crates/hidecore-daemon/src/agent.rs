//! A client for the guest's agent: requests and replies in frames over one
//! vsock connection.

use std::io;

use hidecore_core::guest::{AgentMessage, GUEST_PROTOCOL_VERSION, HostMessage};
use hidecore_core::protocol::{FrameDecoder, encode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

pub struct Agent {
    stream: UnixStream,
    decoder: FrameDecoder,
}

impl Agent {
    /// Greets the agent on a new connection, checking the protocol version.
    pub async fn greet(stream: UnixStream) -> io::Result<Self> {
        let mut agent = Self {
            stream,
            decoder: FrameDecoder::new(),
        };
        match agent
            .ask(&HostMessage::Hello {
                version: GUEST_PROTOCOL_VERSION,
            })
            .await?
        {
            AgentMessage::Hello { version, .. } if version == GUEST_PROTOCOL_VERSION => Ok(agent),
            AgentMessage::Hello { version, .. } => Err(io::Error::other(format!(
                "the guest speaks protocol {version}, this daemon {GUEST_PROTOCOL_VERSION}: \
                 the guest image and the daemon come from different builds"
            ))),
            other => Err(io::Error::other(format!("unexpected greeting {other:?}"))),
        }
    }

    /// Sends one request and waits for its reply. An error reply becomes an
    /// error.
    pub async fn ask(&mut self, message: &HostMessage) -> io::Result<AgentMessage> {
        self.send(message).await?;
        match self.next().await? {
            AgentMessage::Error { message: error } => {
                Err(io::Error::other(format!("{message:?}: {error}")))
            }
            reply => Ok(reply),
        }
    }

    /// Sends a message without waiting: for [`HostMessage::Subscribe`], whose
    /// answers then come through [`Agent::next`].
    pub async fn send(&mut self, message: &HostMessage) -> io::Result<()> {
        let frame = encode(message).map_err(io::Error::other)?;
        self.stream.write_all(&frame).await
    }

    /// The next message from the agent.
    pub async fn next(&mut self) -> io::Result<AgentMessage> {
        let mut buffer = [0; 4096];
        loop {
            if let Some(message) = self
                .decoder
                .next_message::<AgentMessage>()
                .map_err(io::Error::other)?
            {
                return Ok(message);
            }
            let read = self.stream.read(&mut buffer).await?;
            if read == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.decoder.push(&buffer[..read]);
        }
    }
}
