//! A serial adapter that does not exist, for the guest's own driver of standard serial
//! adapters (ADR 0046).
//!
//! Linux makes up a USB controller, and says to a device on it over a stream what it would
//! say over a cable: that is USB/IP. [`serve`] is the device at the other end of that stream,
//! a USB serial adapter of the standard kind (CDC ACM). Whatever is behind it is a [`Port`].
//! A program in Linux finds a `/dev/ttyACM0` with a speed, and with the two lines by which
//! flashing tools restart a board.
//!
//! Written from the [kernel's documentation][usbip] of the protocol, and from the USB
//! specifications of the device.
//!
//! **What comes is read at once, whatever the port does.** The stream crosses the VM on vsock,
//! where one that is not read can stop all others (ADR 0019). So what waits is held here, and
//! it is little: see [`HELD`].
//!
//! [usbip]: https://docs.kernel.org/usb/usbip_protocol.html

#![forbid(unsafe_code)]

mod adapter;
mod device;
pub mod made_up;
#[cfg(test)]
mod tests;
mod wire;

use std::io;

use tokio::io::{AsyncRead, AsyncWrite};

pub use adapter::serve;
pub use device::SPEED;

/// The most bytes that are held in each direction: from Linux, that the port has not taken, and
/// to Linux, that the stream has not. Linux has a third of it on the way at most, because of the size
/// of the packets that the adapter names. Who sends more is no Linux as we know it, and is hung
/// up on.
pub const HELD: usize = 64 << 10;

/// How the device calls itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// The numbers of the maker and of the product, as `lsusb` shows them.
    pub vendor: u16,
    pub product: u16,
    pub maker: String,
    pub name: String,
    /// What two of the same kind are told apart by.
    pub serial: String,
}

impl Identity {
    /// The name that Linux elsewhere gives such an adapter below `/dev/serial/by-id`, so that one
    /// Compose file does on every computer.
    pub fn link(&self) -> String {
        let mut link = String::from("usb");
        for (before, part) in [('-', &self.maker), ('_', &self.name), ('_', &self.serial)] {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            link.push(before);
            let mut space = false;
            for c in part.chars() {
                let was_space = std::mem::replace(&mut space, c.is_whitespace());
                match c {
                    _ if space && was_space => {}
                    'a'..='z' | 'A'..='Z' | '0'..='9' | '#' | '+' | '-' | '.' | ':' | '=' | '@' => {
                        link.push(c);
                    }
                    _ => link.push('_'),
                }
            }
        }
        link.push_str("-if00");
        link
    }
}

/// How a program in Linux has set the port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Bits in a second.
    pub speed: u32,
    /// From 5 to 8.
    pub bits: u8,
    pub parity: Parity,
    pub stop: Stop,
    /// "Data terminal ready" and "request to send". On many boards they lead to the reset
    /// and to the pin that chooses what starts.
    pub dtr: bool,
    pub rts: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            speed: 9600,
            bits: 8,
            parity: Parity::None,
            stop: Stop::One,
            dtr: false,
            rts: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parity {
    None,
    Odd,
    Even,
    Mark,
    Space,
}

/// How many bits end a byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    One,
    OneAndAHalf,
    Two,
}

/// What is behind the adapter. It is called on a thread of its own, one call after the other,
/// so it may wait.
pub trait Port: Send + 'static {
    /// The bytes, both ways. Its end is that of the port, as when a cable is pulled. Dropped, the
    /// port is closed.
    type Line: AsyncRead + AsyncWrite + Send + Unpin + 'static;

    /// A program in Linux opened the port.
    fn open(&mut self, settings: &Settings) -> io::Result<Self::Line>;

    /// It set the port in another way. Not called while no program has it open. An error is told to
    /// Linux, which goes on.
    fn set(&mut self, settings: &Settings) -> io::Result<()>;

    /// Holds the line down, or lets go of it.
    fn hold(&mut self, down: bool) -> io::Result<()>;
}
