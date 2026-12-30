//! What a system writes on its console: the engine's, and one in a whole computer. It can write
//! as much as it likes, so only the last of it is kept, as of what our programs write down.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use crate::log;

/// The longest to wait for the last words of a system that has ended.
const LAST_WORDS: Duration = Duration::from_secs(2);

/// What is being written down.
pub struct Kept(Receiver<()>);

impl Kept {
    /// Waits until all is in the file, of a system that has ended.
    pub fn end(&self) {
        // It never says anything. It hangs up at the end.
        let _ = self.0.recv_timeout(LAST_WORDS);
    }
}

/// Writes down what comes out of `from` in `file`, which begins anew.
pub fn keep(mut from: impl Read + Send + 'static, file: &Path) -> io::Result<Kept> {
    let to = begin(file)?;
    let file = file.to_owned();
    let (end, ended) = channel();
    std::thread::spawn(move || {
        let _end = end;
        let copied = write(
            &mut from,
            to,
            |error| {
                log::line(format_args!("{}: {error}", file.display()));
            },
            || log::keep_small(&file),
        );
        if let Err(error) = copied {
            log::line(format_args!("{}: {error}", file.display()));
        }
    });
    Ok(Kept(ended))
}

/// [`keep`] for who wants a socket to write to.
#[cfg(unix)]
pub fn socket(file: &Path) -> io::Result<UnixStream> {
    let (ours, theirs) = UnixStream::pair()?;
    keep(ours, file)?;
    Ok(theirs)
}

/// Empties the file, and opens it as [`log::keep_small`] wants it.
fn begin(file: &Path) -> io::Result<File> {
    File::create(file)?;
    match fs::remove_file(log::before(file)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => OpenOptions::new().append(true).open(file),
    }
}

/// Goes on when it cannot write: the system must not wait for a disk that is full. `complain`
/// is told once.
fn write(
    from: &mut impl Read,
    mut to: File,
    complain: impl Fn(io::Error),
    keep_small: impl Fn() -> io::Result<()>,
) -> io::Result<()> {
    let mut buffer = [0; 4096];
    let mut complained = false;
    loop {
        let read = match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let written = to.write_all(&buffer[..read]).and_then(|()| keep_small());
        if let Err(error) = written
            && !complained
        {
            complained = true;
            complain(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_of_it_is_kept() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("console.log");
        fs::write(&file, "of the last start").unwrap();
        fs::write(log::before(&file), "of the last start").unwrap();
        let all: Vec<u8> = (0..3_500_000).map(|at| (at / 7) as u8).collect();
        keep(io::Cursor::new(all.clone()), &file).unwrap().end();
        let old = fs::read(log::before(&file)).unwrap();
        let new = fs::read(&file).unwrap();
        let most = (1 << 20) + 4096;
        assert!(old.len() > 1 << 20 && old.len() <= most && new.len() <= most);
        assert!(all.ends_with(&[old, new].concat()));
        assert_eq!(folder.path().read_dir().unwrap().count(), 2);
    }

    #[test]
    fn a_console_that_said_little_has_no_other_file() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("console.log");
        fs::write(log::before(&file), "of the last start").unwrap();
        keep(&b"ready\n"[..], &file).unwrap().end();
        assert_eq!(fs::read(&file).unwrap(), b"ready\n");
        assert!(!log::before(&file).exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_full_disk_holds_nobody_up() {
        let complaints = std::cell::Cell::new(0);
        let full = OpenOptions::new().write(true).open("/dev/full").unwrap();
        let mut said = &[7; 50_000][..];
        write(
            &mut said,
            full,
            |_| complaints.set(complaints.get() + 1),
            || Ok(()),
        )
        .unwrap();
        assert_eq!((said.len(), complaints.get()), (0, 1));
    }
}
