//! The file of a release: from GitHub to the disk, as it was published.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use sha2::{Digest, Sha256};

use crate::cancelled;
use crate::release::{Package, agent};

/// Downloads `package` to `file`, and makes sure that it is what was
/// published: nothing is left when it is not.
pub(crate) fn download(
    package: &Package,
    feed: &str,
    file: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> io::Result<()> {
    cancelled(cancel)?;
    let broken = |error: &dyn std::fmt::Display| {
        io::Error::other(format!("the download did not come through: {error}"))
    };
    let mut answer = agent(feed)
        .get(&package.url)
        .call()
        .map_err(|error| broken(&error))?;
    if answer.status().as_u16() != 200 {
        return Err(broken(&format!("the server answered {}", answer.status())));
    }
    let mut body = answer
        .body_mut()
        .with_config()
        // One more than it should have, to see that it is too long.
        .limit(package.size.saturating_add(1))
        .reader();
    let mut out = File::create(file)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 128 * 1024];
    let mut size = 0;
    loop {
        cancelled(cancel)?;
        let read = body.read(&mut buffer).map_err(|error| broken(&error))?;
        if read == 0 {
            break;
        }
        size += read as u64;
        if size > package.size {
            return Err(broken(&"it is larger than it should be"));
        }
        hash.update(&buffer[..read]);
        out.write_all(&buffer[..read])?;
        progress(size);
    }
    if size != package.size {
        return Err(broken(&"it was cut short"));
    }
    if hex(hash) != package.sha256 {
        return Err(broken(&"its checksum is not the one it was published with"));
    }
    out.flush()
}

pub(crate) fn hex(hash: Sha256) -> String {
    let hash = hash.finalize();
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The SHA-256 of a file, as a release has it.
pub(crate) fn checksum(file: &Path) -> io::Result<String> {
    let mut hash = Sha256::new();
    let mut file = File::open(file)?;
    let mut buffer = vec![0; 128 * 1024];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hex(hash)),
            read => hash.update(&buffer[..read]),
        }
    }
}

/// Makes sure that the disk has every file of a folder, or the one file that an
/// app is, and not only the system's memory.
pub(crate) fn flush(folder: &Path) -> io::Result<()> {
    if folder.is_file() {
        return flush_file(folder);
    }
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            flush(&entry.path())?;
        } else if kind.is_file() {
            flush_file(&entry.path())?;
        }
    }
    #[cfg(unix)]
    File::open(folder)?.sync_all()?;
    Ok(())
}

fn flush_file(file: &Path) -> io::Result<()> {
    // Windows does it only for who may write.
    let file = fs::OpenOptions::new()
        .read(true)
        .write(cfg!(windows))
        .open(file)?;
    file.sync_all()
}
