//! Unix sockets, which only their user can open.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener as StdListener;
use std::path::Path;

use tokio::net::UnixListener;

pub use std::os::unix::net::UnixStream as BlockingStream;
pub use tokio::net::UnixStream as Stream;

pub struct Listener(UnixListener);

impl Listener {
    /// Listens at `path`, in the place of what is left there but never of who
    /// answers: that is another daemon.
    pub fn bind(path: &Path) -> io::Result<Self> {
        if BlockingStream::connect(path).is_ok() {
            return Err(io::Error::other(format!(
                "{} answers: another hidecored is running",
                path.display()
            )));
        }
        forget(path)?;
        let listener = UnixListener::bind(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        Ok(Self(listener))
    }

    pub async fn accept(&mut self) -> io::Result<Stream> {
        Ok(self.0.accept().await?.0)
    }
}

/// Listens for whoever waits. Somebody who connects ends the wait.
pub struct BlockingListener(StdListener);

impl BlockingListener {
    /// Listens at `path`, where nothing may be, in a folder that only the user enters.
    pub fn bind(path: &Path) -> io::Result<Self> {
        let listener = StdListener::bind(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        Ok(Self(listener))
    }

    pub fn accept(&mut self) -> io::Result<BlockingStream> {
        Ok(self.0.accept()?.0)
    }
}

/// Removes what a listener leaves behind.
pub fn forget(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

pub async fn connect(path: &Path) -> io::Result<Stream> {
    Stream::connect(path).await
}

/// Hands a stream over to tokio.
pub fn adopt(stream: BlockingStream) -> io::Result<Stream> {
    stream.set_nonblocking(true)?;
    Stream::from_std(stream)
}
