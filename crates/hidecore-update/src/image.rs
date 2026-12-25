//! The image of a system for a whole computer (ADR 0042): fetched, unpacked and checked in
//! one go, since it has gigabytes. The packed file is never on the disk.

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use ureq::Agent;
use ureq::http::header::{CONTENT_RANGE, RANGE};
use zstd::stream::read::Decoder;

use crate::cancelled;
use crate::package::hex;
use crate::release::agent;

/// How long one answer is read. What is missing then is asked for anew, so a line that went
/// dead without a word is noticed.
const ANSWER: Duration = Duration::from_secs(60);
/// How often in a row an answer may bring nothing.
const TRIES: u32 = 6;
/// Pieces of this size are left out where there is nothing in them. APFS keeps the hole if it
/// has 16 MB, and fills smaller ones.
const PIECE: usize = 64 * 1024;

/// One that can be fetched: a disk image, packed with Zstandard.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Image {
    pub url: String,
    /// Bytes to fetch.
    pub packed: u64,
    /// Of these, in hexadecimal.
    pub packed_sha256: String,
    /// Bytes of the image.
    pub size: u64,
    pub sha256: String,
}

/// What is published at a feed: a system's installer.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Published {
    pub version: String,
    /// As Rust calls it, such as `x86_64`.
    pub architecture: String,
    #[serde(flatten)]
    pub image: Image,
}

/// Asks `feed` what there is.
pub fn published(feed: &str) -> io::Result<Published> {
    let failed = |error: &dyn std::fmt::Display| {
        io::Error::other(format!("cannot ask which version there is: {error}"))
    };
    let mut answer = agent(feed)
        .get(feed)
        .call()
        .map_err(|error| failed(&error))?;
    let status = answer.status();
    if !status.is_success() {
        return Err(failed(&format!("the server answered {status}")));
    }
    let text = answer.body_mut().read_to_string();
    let text = text.map_err(|error| failed(&error))?;
    let mut published: Published = serde_json::from_str(&text).map_err(|error| failed(&error))?;
    // It may be beside the feed.
    let url = &mut published.image.url;
    if !url.contains("://") {
        let beside = feed.rsplit_once('/').map_or(feed, |(folder, _)| folder);
        *url = format!("{beside}/{url}");
    }
    Ok(published)
}

/// Fetches `image` to `file`, and makes sure that it is what was published: nothing is left
/// when it is not. `feed` is the address that led to it. A lost connection is made again, and goes
/// on where it was. `tell` hears the bytes that came.
pub fn fetch(
    image: &Image,
    feed: &str,
    file: &Path,
    cancel: &AtomicBool,
    tell: &mut dyn FnMut(u64),
) -> io::Result<()> {
    let line = Line {
        agent: agent(feed),
        image,
        cancel,
        tell,
        answer: None,
        done: 0,
        hash: Sha256::new(),
        pause: Duration::from_secs(1),
    };
    let fetched = unpack(line, image, file);
    if fetched.is_err() {
        let _ = fs::remove_file(file);
    }
    fetched
}

fn unpack(line: Line, image: &Image, file: &Path) -> io::Result<()> {
    let mut out = File::create(file)?;
    let mut image_hash = Sha256::new();
    let mut unpacked = Decoder::new(line)?;
    let mut piece = vec![0; PIECE];
    let mut size = 0;
    loop {
        let read = full(&mut unpacked, &mut piece)?;
        if read == 0 {
            break;
        }
        let piece = &piece[..read];
        size += read as u64;
        if size > image.size {
            return Err(broken(&"it is larger than it should be"));
        }
        image_hash.update(piece);
        if piece.iter().all(|byte| *byte == 0) {
            out.seek(SeekFrom::Current(read as i64))?;
        } else {
            out.write_all(piece)?;
        }
    }
    let mut line: BufReader<Line> = unpacked.finish();
    // What comes after the last frame counts for the checksum too.
    while full(&mut line, &mut piece)? > 0 {}
    if hex(line.into_inner().hash) != image.packed_sha256 {
        return Err(broken(&"its checksum is not the one it was published with"));
    }
    if size != image.size || hex(image_hash) != image.sha256 {
        return Err(broken(&"what was in it is not what was published"));
    }
    out.set_len(size)?;
    out.sync_all()
}

/// Reads until `piece` is full, or nothing more comes.
fn full(from: &mut impl Read, piece: &mut [u8]) -> io::Result<usize> {
    let mut has = 0;
    while has < piece.len() {
        match from.read(&mut piece[has..])? {
            0 => break,
            read => has += read,
        }
    }
    Ok(has)
}

fn broken(error: &dyn std::fmt::Display) -> io::Error {
    io::Error::other(format!("the download did not come through: {error}"))
}

/// The packed bytes from the first to the last, over as many connections as that takes.
struct Line<'a> {
    agent: Agent,
    image: &'a Image,
    cancel: &'a AtomicBool,
    tell: &'a mut dyn FnMut(u64),
    answer: Option<Box<dyn Read>>,
    done: u64,
    hash: Sha256,
    /// Before the second try. Each one after it waits twice as long.
    pause: Duration,
}

impl Line<'_> {
    /// Asks for what is missing.
    fn ask(&self) -> Result<Box<dyn Read>, Trouble> {
        let mut ask = self.agent.get(&self.image.url);
        if self.done > 0 {
            ask = ask.header(RANGE, format!("bytes={}-", self.done));
        }
        let answer = ask
            .config()
            .timeout_recv_body(Some(ANSWER))
            .build()
            .call()
            .map_err(|error| Trouble::Passes(broken(&error)))?;
        let status = answer.status().as_u16();
        let begins = answer
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|range| {
                range
                    .to_str()
                    .ok()?
                    .strip_prefix("bytes ")?
                    .split('-')
                    .next()
            })
            .and_then(|from| from.parse().ok());
        match status {
            200 if self.done == 0 => {}
            206 if begins == Some(self.done) => {}
            // It begins again, and there is no way back in what was unpacked.
            200 | 206 => {
                return Err(Trouble::Stays(broken(
                    &"the server cannot go on where it was cut",
                )));
            }
            408 | 429 | 500.. => {
                return Err(Trouble::Passes(broken(&format!(
                    "the server answered {status}"
                ))));
            }
            _ => {
                return Err(Trouble::Stays(broken(&format!(
                    "the server answered {status}"
                ))));
            }
        }
        // One more than it should have, to see that it is too long.
        let most = (self.image.packed - self.done).saturating_add(1);
        let body = answer.into_body().into_with_config().limit(most).reader();
        Ok(Box::new(body))
    }

    /// Waits before another try, unless nobody wants it any more.
    fn wait(&self, tries: u32) -> io::Result<()> {
        let look = Duration::from_millis(100);
        let mut left = self.pause * 2_u32.pow(tries.saturating_sub(1));
        while !left.is_zero() {
            cancelled(self.cancel)?;
            let step = left.min(look);
            std::thread::sleep(step);
            left -= step;
        }
        Ok(())
    }
}

/// Whether it may be over the next time.
enum Trouble {
    Passes(io::Error),
    Stays(io::Error),
}

impl Read for Line<'_> {
    fn read(&mut self, piece: &mut [u8]) -> io::Result<usize> {
        let mut tries = 0;
        loop {
            cancelled(self.cancel)?;
            if self.done == self.image.packed || piece.is_empty() {
                return Ok(0);
            }
            let read = match &mut self.answer {
                Some(answer) => match answer.read(piece) {
                    Ok(0) => Err(Trouble::Passes(broken(&"it was cut short"))),
                    Ok(read) => Ok(read),
                    Err(error) => Err(Trouble::Passes(broken(&error))),
                },
                None => match self.ask() {
                    Ok(answer) => {
                        self.answer = Some(answer);
                        continue;
                    }
                    Err(trouble) => Err(trouble),
                },
            };
            match read {
                Ok(read) => {
                    self.done += read as u64;
                    if self.done > self.image.packed {
                        return Err(broken(&"it is larger than it should be"));
                    }
                    self.hash.update(&piece[..read]);
                    (self.tell)(self.done);
                    return Ok(read);
                }
                Err(Trouble::Stays(error)) => return Err(error),
                Err(Trouble::Passes(error)) => {
                    self.answer = None;
                    tries += 1;
                    if tries == TRIES {
                        return Err(error);
                    }
                    self.wait(tries)?;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::testing::Server;

    fn sha256(bytes: &[u8]) -> String {
        hex(Sha256::new_with_prefix(bytes))
    }

    /// Something with a large hole in it, and how it is published.
    fn publish(server: &Server) -> (Vec<u8>, Image) {
        let noise = |seed: u32| {
            (0..400_000_u32)
                .map(move |at| (at.wrapping_add(seed).wrapping_mul(2_654_435_761) >> 13) as u8)
        };
        let mut system: Vec<u8> = noise(1).collect();
        system.resize(system.len() + 32 * 1024 * 1024, 0);
        system.extend(noise(2));
        let packed = zstd::encode_all(&system[..], 3).unwrap();
        let image = Image {
            url: format!("{}/image", server.address),
            packed: packed.len() as u64,
            packed_sha256: sha256(&packed),
            size: system.len() as u64,
            sha256: sha256(&system),
        };
        server.serve("/image", 200, packed);
        (system, image)
    }

    fn get(image: &Image, file: &Path, tell: &mut dyn FnMut(u64)) -> io::Result<()> {
        fetch(image, &image.url, file, &AtomicBool::new(false), tell)
    }

    #[test]
    fn a_line_that_is_cut_goes_on_where_it_was() {
        let server = Server::start();
        let (system, image) = publish(&server);
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("system.img");
        let cut = image.packed as usize / 2 + 1;
        server.cut_after(cut);
        let mut told = Vec::new();
        get(&image, &file, &mut |done| told.push(done)).unwrap();
        assert_eq!(fs::read(&file).unwrap(), system);
        assert_eq!(server.asked(), [0, cut]);
        assert_eq!(told.last(), Some(&image.packed));
        assert!(told.is_sorted());
        let on_disk = fs::metadata(&file).unwrap().blocks() * 512;
        assert!(on_disk < 2 * 1024 * 1024, "the hole takes room: {on_disk}");
    }

    #[test]
    fn a_feed_says_what_there_is() {
        let server = Server::start();
        let (system, image) = publish(&server);
        let feed = format!("{}/hideos.json", server.address);
        let text = serde_json::json!({
            "version": "0.5.0", "architecture": "x86_64", "edition": "workstation",
            "url": "image", "packed": image.packed, "packed_sha256": image.packed_sha256,
            "size": image.size, "sha256": image.sha256,
        });
        server.serve("/hideos.json", 200, text.to_string().into_bytes());
        let found = published(&feed).unwrap();
        assert_eq!((&*found.version, &found.image), ("0.5.0", &image));
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("system.img");
        get(&found.image, &file, &mut |_| {}).unwrap();
        assert_eq!(fs::read(&file).unwrap(), system);
        assert!(published(&format!("{}/none", server.address)).is_err());
    }

    #[test]
    fn nothing_stays_of_what_is_not_as_published() {
        let server = Server::start();
        let (_, image) = publish(&server);
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("system.img");
        let other = "0".repeat(64);
        let wrong = [
            (
                "checksum",
                Image {
                    packed_sha256: other.clone(),
                    ..image.clone()
                },
            ),
            (
                "what was published",
                Image {
                    sha256: other,
                    ..image.clone()
                },
            ),
            (
                "larger",
                Image {
                    size: image.size - 1,
                    ..image.clone()
                },
            ),
            (
                "what was published",
                Image {
                    size: image.size + 1,
                    ..image.clone()
                },
            ),
            (
                "404",
                Image {
                    url: format!("{}/none", server.address),
                    ..image.clone()
                },
            ),
        ];
        for (why, image) in wrong {
            let error = get(&image, &file, &mut |_| {}).unwrap_err().to_string();
            assert!(error.contains(why), "{error}");
            assert!(!file.exists(), "{why}");
        }

        // Nobody wants it any more.
        let cancel = AtomicBool::new(false);
        let mut tell = |_| cancel.store(true, Ordering::Relaxed);
        let error = fetch(&image, &image.url, &file, &cancel, &mut tell).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(!file.exists());
    }
}
