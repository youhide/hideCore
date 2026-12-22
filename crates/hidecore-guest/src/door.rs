//! Where the daemon comes in: vsock in the VM, a Unix socket in a folder only
//! the user can open in the box that takes its place on Linux (ADR 0028).

use std::io;
use std::path::Path;
use std::pin::Pin;
use std::task::{Context, Poll};

use hidecore_core::boxed;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{UnixListener, UnixStream};
use tokio_vsock::{VMADDR_CID_ANY, VMADDR_CID_HOST, VsockAddr, VsockListener, VsockStream};

use crate::init;

/// The box's folder of sockets.
pub const DOOR: &str = "/run/door";

pub enum Listener {
    Vsock(VsockListener),
    Unix(UnixListener),
}

pub enum Stream {
    Vsock(VsockStream),
    Unix(UnixStream),
}

impl Listener {
    /// Listens on `port` for the daemon. What comes while the queue is full is
    /// refused by vsock, not kept waiting as over TCP, and the library's queue of
    /// 128 is short for a browser or a load test at a published port. Listening
    /// again makes it longer.
    pub fn bind(port: u32) -> io::Result<Self> {
        const QUEUE: i32 = 4096;
        if init::boxed() {
            let socket = boxed::socket(Path::new(DOOR), port);
            let listener = UnixListener::bind(socket)?;
            rustix::net::listen(&listener, QUEUE)?;
            return Ok(Self::Unix(listener));
        }
        let listener = VsockListener::bind(VsockAddr::new(VMADDR_CID_ANY, port))?;
        rustix::net::listen(&listener, QUEUE)?;
        Ok(Self::Vsock(listener))
    }

    /// The next connection of the daemon's. Vsock has no namespaces, so a
    /// container or a machine could ask too: the kernel gives them no way here,
    /// and this does not depend on it.
    pub async fn accept(&self) -> io::Result<Stream> {
        match self {
            Self::Vsock(listener) => loop {
                let (stream, peer) = listener.accept().await?;
                if peer.cid() == VMADDR_CID_HOST {
                    return Ok(Stream::Vsock(stream));
                }
                log!("connection from {peer:?}: refused");
            },
            Self::Unix(listener) => Ok(Stream::Unix(listener.accept().await?.0)),
        }
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Vsock(stream) => Pin::new(stream).poll_read(cx, buffer),
            Self::Unix(stream) => Pin::new(stream).poll_read(cx, buffer),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Vsock(stream) => Pin::new(stream).poll_write(cx, bytes),
            Self::Unix(stream) => Pin::new(stream).poll_write(cx, bytes),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Vsock(stream) => Pin::new(stream).poll_flush(cx),
            Self::Unix(stream) => Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Vsock(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Unix(stream) => Pin::new(stream).poll_shutdown(cx),
        }
    }
}
