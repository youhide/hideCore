//! Ports with nothing behind them, to try the adapter where there is no board.

use std::io;
use std::pin::Pin;
use std::str::FromStr;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf, SimplexStream};

use crate::{Identity, Port, Settings};

/// What it does with bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MadeUp {
    /// It says what it is told, as with the two wires joined.
    Echo,
    /// It says 0, 1, 2 and so on up to 255, and that again without an end. What it is told goes nowhere.
    Endless,
    /// It takes nothing and says nothing.
    Stuck,
}

impl MadeUp {
    /// Its numbers are for trials: <https://pid.codes/1209/0001/>.
    pub fn identity(self) -> Identity {
        Identity {
            vendor: 0x1209,
            product: 0x0001,
            maker: "hideCore".to_owned(),
            name: "Made-up serial port".to_owned(),
            serial: format!("{self:?}").to_lowercase(),
            interface: 0,
        }
    }
}

impl FromStr for MadeUp {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, String> {
        [Self::Echo, Self::Endless, Self::Stuck]
            .into_iter()
            .find(|one| one.identity().serial == name)
            .ok_or_else(|| format!("no made-up port {name:?}: there are echo, endless and stuck"))
    }
}

impl Port for MadeUp {
    type Line = Line;

    fn open(&mut self, _: &Settings) -> io::Result<Line> {
        Ok(match self {
            Self::Echo => Line::Echo(SimplexStream::new_unsplit(4096)),
            Self::Endless => Line::Endless(0),
            Self::Stuck => Line::Stuck,
        })
    }

    fn set(&mut self, _: &Settings) -> io::Result<()> {
        Ok(())
    }

    fn hold(&mut self, _: bool) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Debug)]
pub enum Line {
    Echo(SimplexStream),
    /// With what it says next.
    Endless(u8),
    Stuck,
}

impl AsyncRead for Line {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Echo(echo) => Pin::new(echo).poll_read(context, buffer),
            Self::Endless(next) => {
                while buffer.remaining() > 0 {
                    buffer.put_slice(&[*next]);
                    *next = next.wrapping_add(1);
                }
                Poll::Ready(Ok(()))
            }
            Self::Stuck => Poll::Pending,
        }
    }
}

impl AsyncWrite for Line {
    fn poll_write(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Echo(echo) => Pin::new(echo).poll_write(context, bytes),
            Self::Endless(_) => Poll::Ready(Ok(bytes.len())),
            Self::Stuck => Poll::Pending,
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}
