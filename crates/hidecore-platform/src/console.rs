//! What the system in a whole computer writes on its console. It can write as much as it likes,
//! so only the last of it is kept.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;

/// The most that a file has of it. The one before is there, too, under another name.
const MOST: usize = 1 << 20;

/// Writes down in `file` what comes out of the socket that is returned.
pub fn keep(file: &Path) -> io::Result<UnixStream> {
    let (ours, theirs) = UnixStream::pair()?;
    let first = File::create(file)?;
    let file = file.to_owned();
    std::thread::spawn(move || {
        if let Err(error) = write(ours, &file, first, MOST) {
            crate::log::line(format_args!("{}: {error}", file.display()));
        }
    });
    Ok(theirs)
}

fn write(mut from: impl Read, file: &Path, mut to: File, most: usize) -> io::Result<()> {
    let mut buffer = [0; 4096];
    let mut has = 0;
    let mut failed = None;
    loop {
        let read = match from.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if failed.is_some() {
            // The system inside must not wait for a disk that is full.
            continue;
        }
        let written = (|| {
            if has + read > most {
                std::fs::rename(file, file.with_extension("old.log"))?;
                to = File::create(file)?;
                has = 0;
            }
            to.write_all(&buffer[..read])
        })();
        has += read;
        failed = written.err();
    }
    failed.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_of_it_is_kept() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("console.log");
        let all: Vec<u8> = (0..50_000).map(|at| (at / 7) as u8).collect();
        write(&all[..], &file, File::create(&file).unwrap(), 10_000).unwrap();
        let old = std::fs::read(folder.path().join("console.old.log")).unwrap();
        let new = std::fs::read(&file).unwrap();
        assert!(old.len() <= 10_000 && new.len() <= 10_000);
        assert!(all.ends_with(&[old, new].concat()));
        assert_eq!(folder.path().read_dir().unwrap().count(), 2);
    }
}
