//! The daemon's sockets: Unix sockets, which on Windows will be named pipes
//! (M8).

#[cfg(unix)]
pub use std::os::unix::net::UnixStream as Socket;

#[cfg(windows)]
pub use windows::Socket;

/// hideCore has no Windows backend yet, so there is nothing to connect to:
/// this keeps the crates that use the sockets building there.
#[cfg(windows)]
mod windows {
    use std::io::{self, Read, Write};
    use std::net::Shutdown;
    use std::path::Path;
    use std::time::Duration;

    #[derive(Debug)]
    pub enum Socket {}

    impl Socket {
        pub fn connect(_: &Path) -> io::Result<Self> {
            Err(io::ErrorKind::NotFound.into())
        }

        pub fn try_clone(&self) -> io::Result<Self> {
            match *self {}
        }

        pub fn set_read_timeout(&self, _: Option<Duration>) -> io::Result<()> {
            match *self {}
        }

        pub fn shutdown(&self, _: Shutdown) -> io::Result<()> {
            match *self {}
        }
    }

    impl Read for Socket {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            match *self {}
        }
    }

    impl Write for Socket {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            match *self {}
        }

        fn flush(&mut self) -> io::Result<()> {
            match *self {}
        }
    }

    impl Write for &Socket {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            match **self {}
        }

        fn flush(&mut self) -> io::Result<()> {
            match **self {}
        }
    }
}
