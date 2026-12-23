//! The first listens on a pipe with a name of the user's, and the next asks there.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures::channel::mpsc;
use hidecore_core::paths::Paths;
use hidecore_platform::ipc::{BlockingStream, Listener, Stream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{Asked, Found, Instance, PATIENCE};

/// The answer of one that has shown its window. One that leaves gives none.
const SHOWN: &[u8] = b"shown";
/// More than any version has.
const LONGEST: u64 = 64;

/// The pipe is the process's own until it ends.
pub struct Name;

/// Looks for one that runs. An error where nobody can say. One that comes `at_login` leaves
/// another as it is.
pub fn find(at_login: bool) -> io::Result<Found> {
    let paths = Paths::current().ok_or_else(|| io::Error::other("no home folder"))?;
    find_at(&pipe(&paths.control_socket), at_login)
}

/// Beside the daemon's own pipe, `\\.\pipe\hidecore-ana`: `\\.\pipe\hidecore-app-ana`.
fn pipe(control: &Path) -> PathBuf {
    let control = control.to_string_lossy();
    control.replacen("hidecore-", "hidecore-app-", 1).into()
}

fn find_at(pipe: &Path, at_login: bool) -> io::Result<Found> {
    let begin = Instant::now();
    loop {
        let taken = match listen(pipe) {
            Ok(asked) => return Ok(Found::Nobody(Instance { asked, name: Name })),
            Err(error) => error,
        };
        // One that is just gone does not answer, and one that leaves is there a moment
        // longer.
        match BlockingStream::connect(pipe) {
            Ok(_) if at_login => return Ok(Found::Another),
            Ok(stream) => {
                if ask(stream).is_ok_and(|shown| shown) {
                    return Ok(Found::Another);
                }
            }
            Err(_) => {}
        }
        if begin.elapsed() >= PATIENCE {
            return Err(taken);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Whether the one that has the pipe has shown its window.
fn ask(mut stream: BlockingStream) -> io::Result<bool> {
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.write_all(env!("CARGO_PKG_VERSION").as_bytes())?;
    stream.shutdown(Shutdown::Write)?;
    let mut answer = Vec::new();
    stream.take(LONGEST).read_to_end(&mut answer)?;
    Ok(answer == SHOWN)
}

/// Has the pipe, unless another does, and tells what those ask for who come to it.
fn listen(pipe: &Path) -> io::Result<mpsc::UnboundedReceiver<Asked>> {
    let (tell, asked) = mpsc::unbounded();
    let (bound, is_bound) = std::sync::mpsc::channel();
    let pipe = pipe.to_owned();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    std::thread::Builder::new()
        .name("one app".to_owned())
        .spawn(move || {
            runtime.block_on(async move {
                let mut listener = match Listener::bind(&pipe) {
                    Ok(listener) => listener,
                    Err(error) => {
                        let _ = bound.send(Err(error));
                        return;
                    }
                };
                let _ = bound.send(Ok(()));
                while !tell.is_closed() {
                    match listener.accept().await {
                        Ok(stream) => {
                            let answered = answer(stream, &tell);
                            let _ = tokio::time::timeout(PATIENCE, answered).await;
                        }
                        Err(error) => {
                            log::warn!("could not hear another hideCore: {error}");
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        }
                    }
                }
            });
        })?;
    is_bound
        .recv()
        .unwrap_or_else(|_| Err(io::Error::other("nobody listens")))?;
    Ok(asked)
}

async fn answer(stream: Stream, tell: &mpsc::UnboundedSender<Asked>) -> io::Result<()> {
    let (reads, mut writes) = tokio::io::split(stream);
    let mut version = String::new();
    reads.take(LONGEST).read_to_string(&mut version).await?;
    // One that only looked whether somebody is here.
    if version.is_empty() {
        return Ok(());
    }
    let asked = Asked::by(&version);
    let shows = matches!(asked, Asked::Open);
    let _ = tell.unbounded_send(asked);
    if shows {
        writes.write_all(SHOWN).await?;
    }
    writes.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_pipe(name: &str) -> PathBuf {
        let id = std::process::id();
        pipe(Path::new(&format!(r"\\.\pipe\hidecore-test-{name}-{id}")))
    }

    fn first(pipe: &Path) -> Instance {
        match find_at(pipe, false).unwrap() {
            Found::Nobody(instance) => instance,
            Found::Another => panic!("somebody is there"),
        }
    }

    #[test]
    fn the_pipe_is_not_the_daemons() {
        assert_eq!(
            pipe(Path::new(r"\\.\pipe\hidecore-ana")),
            Path::new(r"\\.\pipe\hidecore-app-ana")
        );
    }

    #[test]
    fn the_next_has_the_first_show_its_window() {
        let pipe = a_pipe("next");
        let mut instance = first(&pipe);
        // One that came at login leaves it where it is.
        assert!(matches!(find_at(&pipe, true), Ok(Found::Another)));
        assert!(matches!(find_at(&pipe, false), Ok(Found::Another)));
        assert!(matches!(instance.asked.try_recv(), Ok(Asked::Open)));
        assert!(instance.asked.try_recv().is_err());
    }

    #[test]
    fn one_of_another_version_is_to_leave() {
        let pipe = a_pipe("version");
        let mut instance = first(&pipe);
        let mut other = BlockingStream::connect(&pipe).unwrap();
        other.write_all(b"0.0.1").unwrap();
        other.shutdown(Shutdown::Write).unwrap();
        let mut answer = Vec::new();
        other.read_to_end(&mut answer).unwrap();
        assert_eq!(answer, b"");
        assert!(matches!(instance.asked.try_recv(), Ok(Asked::Leave)));
    }
}
