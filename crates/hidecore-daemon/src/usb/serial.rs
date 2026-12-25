//! A serial port of this computer, behind the adapter that Linux sees.

use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};

use hidecore_usb::{Parity, Port, Settings, Stop};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use serialport::{DataBits, ErrorKind, SerialPort, StopBits, TTYPort};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::unix::pipe::{Receiver, Sender};

/// Every port takes this, and Linux begins with it too.
const FIRST: u32 = 9600;

/// The port of this file, `/dev/cu.usbserial-10`.
pub struct Serial {
    file: PathBuf,
    /// The speed that it is opened with.
    first: u32,
    /// While it is open, to set it by, and how it is set.
    open: Option<(TTYPort, Settings)>,
}

impl Serial {
    pub fn new(file: PathBuf) -> Self {
        Self {
            file,
            first: FIRST,
            open: None,
        }
    }
}

impl Port for Serial {
    type Line = Line;

    fn open(&mut self, settings: &Settings) -> io::Result<Line> {
        let in_use = || {
            io::Error::new(
                io::ErrorKind::ResourceBusy,
                "another program on this computer had it open",
            )
        };
        let failed = |why: &dyn std::fmt::Display| {
            io::Error::other(format!("it could not be opened: {why}"))
        };
        // Opened a second time for the bytes, as what is set below is for one that waits.
        let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let bytes =
            rustix::fs::open(&self.file, flags, Mode::empty()).map_err(|error| match error {
                Errno::BUSY => in_use(),
                error => failed(&io::Error::from(error)),
            })?;
        let port = serialport::new(self.file.to_string_lossy(), self.first);
        // For this one alone, or two programs would each get half of what comes.
        let port = TTYPort::open(&port).map_err(|error| match error.kind {
            ErrorKind::NoDevice => in_use(),
            _ => failed(&error),
        })?;
        let line = Line {
            comes: Receiver::from_owned_fd_unchecked(bytes.try_clone()?)?,
            goes: Sender::from_owned_fd_unchecked(bytes)?,
        };
        // A port that is opened has both lines up.
        let first = Settings {
            speed: self.first,
            dtr: true,
            rts: true,
            ..Settings::default()
        };
        self.open = Some((port, first));
        // What it does not take is no reason to have no port: Linux hears of it when it asks for that.
        let _ = self.set(settings);
        Ok(line)
    }

    fn set(&mut self, new: &Settings) -> io::Result<()> {
        let Some((port, now)) = &mut self.open else {
            return Ok(());
        };
        // Only what is another: a flashing tool moves the lines within milliseconds.
        if new.speed != now.speed {
            port.set_baud_rate(new.speed)?;
            now.speed = new.speed;
        }
        if new.bits != now.bits {
            port.set_data_bits(match new.bits {
                5 => DataBits::Five,
                6 => DataBits::Six,
                7 => DataBits::Seven,
                _ => DataBits::Eight,
            })?;
            now.bits = new.bits;
        }
        if new.parity != now.parity {
            port.set_parity(match new.parity {
                Parity::None => serialport::Parity::None,
                Parity::Odd => serialport::Parity::Odd,
                Parity::Even => serialport::Parity::Even,
                Parity::Mark | Parity::Space => return Err(io::ErrorKind::Unsupported.into()),
            })?;
            now.parity = new.parity;
        }
        if new.stop != now.stop {
            port.set_stop_bits(match new.stop {
                Stop::One => StopBits::One,
                Stop::Two => StopBits::Two,
                Stop::OneAndAHalf => return Err(io::ErrorKind::Unsupported.into()),
            })?;
            now.stop = new.stop;
        }
        // One after the other. Between the two both are up or both are down, which the circuit that
        // restarts a board takes for nothing.
        if new.dtr != now.dtr {
            port.write_data_terminal_ready(new.dtr)?;
            now.dtr = new.dtr;
        }
        if new.rts != now.rts {
            port.write_request_to_send(new.rts)?;
            now.rts = new.rts;
        }
        Ok(())
    }

    fn hold(&mut self, down: bool) -> io::Result<()> {
        match &self.open {
            Some((port, _)) if down => port.set_break()?,
            Some((port, _)) => port.clear_break()?,
            None => {}
        }
        Ok(())
    }

    fn close(&mut self) {
        self.open = None;
    }
}

/// The bytes of an open port. A special file is read and written as a pipe is.
pub struct Line {
    comes: Receiver,
    goes: Sender,
}

impl AsyncRead for Line {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.comes).poll_read(context, buffer)
    }
}

impl AsyncWrite for Line {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.goes).poll_write(context, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.goes).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.goes).poll_shutdown(context)
    }
}

#[cfg(target_os = "macos")]
pub use mac::{names, plugged_in};

#[cfg(target_os = "macos")]
mod mac {
    use std::path::Path;

    use hidecore_usb::Identity;
    use serialport::{SerialPortType, UsbPortInfo};

    use super::*;

    /// How the files are called that programs open. Each port has a second one, `tty.…`, which waits
    /// for a modem.
    const OURS: &str = "cu.";

    pub fn names(folder: &Path) -> io::Result<Vec<PathBuf>> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(OURS) {
                names.push(entry.path());
            }
        }
        names.sort();
        Ok(names)
    }

    /// The ports that came by USB. The Mac has others, for its own ends.
    pub fn plugged_in() -> io::Result<Vec<(Identity, PathBuf)>> {
        let ports = serialport::available_ports()?.into_iter();
        let ports = ports.filter_map(|port| {
            let file = PathBuf::from(port.port_name);
            let is_ours = file.file_name()?.to_string_lossy().starts_with(OURS);
            match port.port_type {
                SerialPortType::UsbPort(info) if is_ours => Some((identity(info), file)),
                _ => None,
            }
        });
        let mut ports: Vec<_> = ports.collect();
        ports.sort_by(|one, other| one.1.cmp(&other.1));
        ports.dedup_by(|one, other| one.1 == other.1);
        Ok(ports)
    }

    fn identity(info: UsbPortInfo) -> Identity {
        let mut identity = Identity {
            vendor: info.vid,
            product: info.pid,
            maker: info.manufacturer.unwrap_or_default(),
            name: info.product.unwrap_or_default(),
            serial: info.serial_number.unwrap_or_default(),
            interface: info.interface.unwrap_or(0),
        };
        if !identity.has_its_own_driver() {
            // A standard one is two functions, one after the other. macOS has the port at the second,
            // which has the bytes, and Linux at the first.
            identity.interface = identity.interface.saturating_sub(1);
        }
        identity
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    /// On macOS a terminal takes no speed, and the port is opened as one that has none.
    const HAS_SPEED: bool = cfg!(not(target_os = "macos"));

    /// A terminal in the place of a port: it has none of the lines.
    #[tokio::test]
    async fn a_port_is_opened_set_and_let_go() {
        let (mut board, end) = TTYPort::pair().unwrap();
        let file = PathBuf::from(end.name().unwrap());
        let terminal = |file: &PathBuf| Serial {
            first: if HAS_SPEED { FIRST } else { 0 },
            ..Serial::new(file.clone())
        };
        let mut port = terminal(&file);
        let settings = Settings {
            speed: 115_200,
            ..Settings::default()
        };
        let mut line = port.open(&settings).unwrap();
        assert!(!HAS_SPEED || board.baud_rate().unwrap() == 115_200);
        line.write_all(b"hello").await.unwrap();
        let mut said = [0; 5];
        board.read_exact(&mut said).unwrap();
        assert_eq!(&said, b"hello");
        // It waits for what comes, and holds nobody up meanwhile.
        let answer = tokio::task::spawn_blocking(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            board.write_all(b"\r\nok\x03").unwrap();
            board
        });
        let mut said = [0; 5];
        line.read_exact(&mut said).await.unwrap();
        assert_eq!(&said, b"\r\nok\x03", "as it is, and no terminal's");
        let board = answer.await.unwrap();

        // What a terminal has none of is not looked at here: bits, parity and lines.
        let _ = port.set(&Settings {
            speed: 9600,
            ..settings
        });
        assert!(!HAS_SPEED || board.baud_rate().unwrap() == 9600);
        let odd = Settings {
            parity: Parity::Mark,
            ..settings
        };
        assert!(port.set(&odd).is_err());

        // Nobody else has it meanwhile. Closed, it can be had again.
        let refused = terminal(&file).open(&settings).map(drop);
        let refused = refused.unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::ResourceBusy, "{refused}");
        drop(line);
        port.close();
        let mut line = port.open(&settings).unwrap();
        assert!(!HAS_SPEED || board.baud_rate().unwrap() == 115_200);

        // Pulled out.
        drop(board);
        let gone = line.read(&mut [0; 8]).await;
        assert!(!matches!(gone, Ok(1..)), "{gone:?}");
    }

    #[test]
    fn a_port_that_is_not_there_says_so() {
        let open = Serial::new("/dev/cu.none".into()).open(&Settings::default());
        let said = open.map(drop).unwrap_err().to_string();
        assert!(
            said.starts_with("it could not be opened: No such file"),
            "{said}"
        );
    }
}
