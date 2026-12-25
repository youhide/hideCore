//! How hideCore's programs reach each other, and Docker's reach hideCore, on one
//! computer: the only place that knows of Unix sockets and named pipes.
//!
//! A [`Stream`] is for tokio and a [`BlockingStream`] for whoever waits. Both carry
//! bytes in two ways, and either way can end before the other: `shutdown`, after
//! which the other end reads what was sent and then nothing more.
//!
//! On macOS and Linux they are Unix sockets, by their own names. On Windows they are
//! named pipes, which do the same as far as hideCore needs it
//! ([ADR 0033](../../../docs/adr/0033-on-windows-the-box-runs-in-a-wsl-distribution.md), 4).

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as system;

#[cfg(windows)]
use crate::windows::pipe as system;

pub use system::{BlockingListener, BlockingStream, Listener, Stream, adopt, connect, forget};

use std::io;

/// Two ends of one connection, for tokio.
pub fn pair() -> io::Result<(Stream, Stream)> {
    let (one, other) = BlockingStream::pair()?;
    Ok((adopt(one)?, adopt(other)?))
}

#[cfg(test)]
mod tests;
