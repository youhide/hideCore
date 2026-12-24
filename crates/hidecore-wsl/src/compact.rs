//! What giving space back takes of WSL (ADR 0033, 8). In which order, and what is said to the
//! user, is the daemon's.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use hidecore_core::wsl::{DISTRIBUTION, ROOM, Room, TRIM, Trimming, launcher_of};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::distribution::{DISK, Distribution, as_root};
use crate::program::{Ended, SOON};

/// The first WSL that was released with `--compact`.
const HAS_IT: (u32, u32, u32) = (3, 0, 1);
/// A disk of 70 GB took a minute. To give up earlier would end nothing: WSL goes on.
const COMPACTS: Duration = Duration::from_secs(60 * 60);
/// How long nothing may be heard while Windows is told what is free. What was written just before
/// has to reach the disk first.
const TRIMS: Duration = Duration::from_secs(5 * 60);
/// How much of the disk is copied at once.
const PIECE: usize = 4 << 20;

/// What fails where the launcher does.
const LOOKS: &str = "looking into hideCore's disk";

/// Beside the disk while there is a copy of it.
const NOTE: &str = "copy.json";

/// A copy of the disk's file that is there, or is being made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Copied {
    /// It has a folder of its own.
    pub file: PathBuf,
    /// Without this the disk was not touched yet.
    pub whole: bool,
    /// What Docker had then, as the daemon wrote it down.
    pub before: Value,
}

impl Copied {
    /// The one that the disk in `folder` has.
    pub fn read(folder: &Path) -> io::Result<Option<Self>> {
        match fs::read(folder.join(NOTE)) {
            Ok(note) => Ok(Some(serde_json::from_slice(&note)?)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn write(&self, folder: &Path) -> io::Result<()> {
        let mut note = File::create(folder.join(NOTE))?;
        note.write_all(&serde_json::to_vec(self)?)?;
        note.sync_all()
    }

    /// Deletes the copy, and what was written down of it.
    pub fn remove(&self, folder: &Path) -> io::Result<()> {
        gone(fs::remove_file(&self.file))?;
        if let Some(own) = self.file.parent() {
            // Not with something in it that is not hideCore's.
            let _ = fs::remove_dir(own);
        }
        gone(fs::remove_file(folder.join(NOTE)))
    }
}

fn gone(removed: io::Result<()>) -> io::Result<()> {
    match removed {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

impl Distribution {
    /// The disk's file.
    pub fn disk(&self) -> PathBuf {
        self.folder.join(DISK)
    }

    /// Whether this computer's WSL can compact one distribution.
    pub fn can_compact(&self) -> io::Result<()> {
        let version = self.wsl.ask(&["--version"])?;
        let known = version.out.lines().next().and_then(three);
        match known {
            Some(version) if version < HAS_IT => Err(io::Error::other(format!(
                "this computer's WSL is {}.{}.{}, and giving space back needs {}.{}.{} or newer. \
                 In a terminal: wsl --update. That ends what runs in all distributions",
                version.0, version.1, version.2, HAS_IT.0, HAS_IT.1, HAS_IT.2
            ))),
            // One that is not understood says itself what it cannot do.
            _ => Ok(()),
        }
    }

    /// What is in the disk. It starts the distribution, though not the box.
    pub fn room(&self) -> io::Result<Room> {
        let ended = self.wsl.run(self.looks(ROOM)?, SOON, |_| Ok(()))?;
        if !ended.worked() {
            return Err(failed(LOOKS, &ended));
        }
        Ok(serde_json::from_str(&ended.out)?)
    }

    /// The same, once Windows was told what is free. WSL does so too before it compacts, but
    /// says nothing if it could not. The box may run meanwhile. `tell` hears how much of the disk is
    /// done, and of how much, and says whether to go on: if not, this is `None`.
    pub fn trim(&self, tell: &mut dyn FnMut(u64, u64) -> bool) -> io::Result<Option<Room>> {
        let mut last = String::new();
        let mut each = |line: &str| match serde_json::from_str::<Trimming>(line) {
            Ok(Trimming { done, total }) => tell(done, total),
            Err(_) => {
                line.clone_into(&mut last);
                true
            }
        };
        let Some(ended) = self.wsl.follow(self.looks(TRIM)?, TRIMS, &mut each)? else {
            return Ok(None);
        };
        if !ended.worked() {
            return Err(failed(LOOKS, &ended));
        }
        Ok(Some(serde_json::from_str(&last)?))
    }

    /// The arguments that run this version's own launcher.
    fn looks(&self, what: &str) -> io::Result<Vec<String>> {
        let launcher = launcher_of(&self.package.name()?);
        Ok(as_root(&launcher, &[what])
            .into_iter()
            .map(Into::into)
            .collect())
    }

    /// The other distributions that run.
    pub fn others(&self) -> io::Result<Vec<String>> {
        let mut running = self.wsl.list(&["--list", "--running", "--quiet"])?;
        running.retain(|name| !name.eq_ignore_ascii_case(DISTRIBUTION));
        Ok(running)
    }

    /// Ends the distribution, after which nothing writes to its disk. The box is to have ended.
    pub fn end(&self) -> io::Result<()> {
        let ended = self
            .wsl
            .run(["--terminate", DISTRIBUTION], SOON, |_| Ok(()))?;
        if ended.worked() {
            return Ok(());
        }
        Err(failed("ending hideCore's distribution", &ended))
    }

    /// Copies the disk of a distribution that has ended to `file`, which must not be there.
    /// `tell` hears how many bytes are done, and of how many.
    pub fn copy(&self, file: &Path, tell: &mut dyn FnMut(u64, u64)) -> io::Result<()> {
        // WSL holds it open for minutes more, and lets others read.
        let mut from = File::open(self.disk())?;
        let total = from.metadata()?.len();
        if let Some(folder) = file.parent() {
            fs::create_dir_all(folder)?;
        }
        let mut to = OpenOptions::new().write(true).create_new(true).open(file)?;
        // What has no room is to fail now.
        to.set_len(total)?;
        let mut piece = vec![0; PIECE];
        let mut done = 0;
        loop {
            let read = from.read(&mut piece)?;
            if read == 0 {
                break;
            }
            to.write_all(&piece[..read])?;
            done += read as u64;
            tell(done, total);
        }
        if done != total {
            return Err(io::Error::other(
                "hideCore's disk changed while it was copied",
            ));
        }
        to.sync_all()
    }

    /// Compares a copy with the disk, and puts right what differs. How many pieces did: only
    /// once that is none is it a copy. The distribution ends some seconds after WSL has said
    /// that it did, and writes until then.
    pub fn compare(&self, file: &Path, tell: &mut dyn FnMut(u64, u64)) -> io::Result<usize> {
        let mut from = File::open(self.disk())?;
        let mut copy = OpenOptions::new().read(true).write(true).open(file)?;
        let total = from.metadata()?.len();
        copy.set_len(total)?;
        let (mut piece, mut copied) = (Vec::new(), Vec::new());
        let (mut done, mut differ) = (0, 0);
        while done < total {
            for (file, piece) in [(&mut from, &mut piece), (&mut copy, &mut copied)] {
                piece.clear();
                file.take(PIECE as u64).read_to_end(piece)?;
            }
            if piece.is_empty() {
                return Err(io::Error::other(
                    "hideCore's disk changed while it was compared",
                ));
            }
            if piece != copied {
                differ += 1;
                copy.seek(SeekFrom::Start(done))?;
                copy.write_all(&piece)?;
            }
            done += piece.len() as u64;
            tell(done, total);
        }
        copy.sync_all()?;
        Ok(differ)
    }

    /// Has WSL compact the disk. It ends what runs in the distribution, and lets nobody start
    /// it until it is done, also where this has given up.
    pub fn compact(&self) -> io::Result<()> {
        let args = ["--manage", DISTRIBUTION, "--compact"];
        let ended = self.wsl.run(args, COMPACTS, |_| Ok(()))?;
        if ended.worked() {
            return Ok(());
        }
        Err(failed("WSL did not compact hideCore's disk", &ended))
    }
}

fn failed(what: &str, ended: &Ended) -> io::Error {
    io::Error::other(format!("{what}: {}", ended.said))
}

/// The first three parts of the version in a line, whatever is said before it.
fn three(line: &str) -> Option<(u32, u32, u32)> {
    let version = line
        .split_whitespace()
        .rfind(|word| word.starts_with(|c: char| c.is_ascii_digit()))?;
    let mut parts = version.split(['.', '-']).map(str::parse);
    let mut next = || parts.next()?.ok();
    Some((next()?, next()?, next()?))
}
