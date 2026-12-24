//! What giving space back takes of WSL (ADR 0033, 8). In which order, and what is said to the
//! user, is the daemon's.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use hidecore_core::disk::{COPY_FOLDER, Copied, Stage};
use hidecore_core::wsl::{DISTRIBUTION, LOOK, ROOM, Room, TRIM, Trimming, launcher_of};
use hidecore_platform::files;
use serde::Serialize;
use serde::de::{DeserializeOwned, IgnoredAny};

use crate::distribution::{DISK, Distribution, as_root};
use crate::program::{Ended, SOON};

/// The first WSL that was released with `--compact`.
const HAS_IT: (u32, u32, u32) = (3, 0, 1);
/// A disk of 70 GB took a minute. To give up earlier would end nothing: WSL goes on.
const COMPACTS: Duration = Duration::from_secs(60 * 60);
/// How long nothing may be heard while Windows is told what is free. What was written just before
/// has to reach the disk first.
const TRIMS: Duration = Duration::from_secs(5 * 60);
/// How long it may take to go through all names: 400,000 of them took 10 s on an SSD.
const WALKS: Duration = Duration::from_secs(30 * 60);
/// What the name of a copy begins with.
const COPY: &str = "hideCore-disk-";
/// How much of the disk is copied at once.
const PIECE: usize = 4 << 20;

/// What fails where the launcher does.
const LOOKS: &str = "looking into hideCore's disk";

/// Beside the disk while there is a copy of it.
const NOTE: &str = "copy.json";
/// The same while it is written, and one that could not be read.
const NEW_NOTE: &str = "copy.json.new";
const BAD_NOTE: &str = "copy.json.unreadable";

/// The copy that the disk in `folder` has. Where the note cannot be read, this says where to look.
pub fn noted<T: DeserializeOwned>(folder: &Path) -> io::Result<Option<Copied<T>>> {
    let file = folder.join(NOTE);
    let note = match fs::read(&file) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        note => note?,
    };
    serde_json::from_slice(&note).map(Some).map_err(|error| {
        io::Error::other(format!(
            "hideCore's disk was copied at an earlier time, and the note of where to, {}, cannot be \
             read ({error}). {}. If nothing is missing in hideCore, delete it",
            file.display(),
            look_for(folder),
        ))
    })
}

/// Where a copy may be that nobody knows the place of.
fn look_for(folder: &Path) -> String {
    format!(
        "Look for a file {COPY}*.vhdx in {}, in a folder \"{COPY_FOLDER}\" on your other drives, or \
         where you had it copied to",
        folder.join("copy").display()
    )
}

/// What to tell somebody who deletes everything, where a copy may stay whose note cannot be read,
/// or could not when it was put aside.
pub(crate) fn may_stay(folder: &Path) -> Option<String> {
    let is_lost = folder.join(BAD_NOTE).exists() || noted::<IgnoredAny>(folder).is_err();
    is_lost.then(|| {
        format!(
            "There may still be a copy of hideCore's disk, with all that was in your volumes, and \
             hideCore cannot tell where. {}",
            look_for(folder)
        )
    })
}

/// Takes a note that cannot be read out of the way, once the user was told. Where it is now.
pub fn put_note_aside(folder: &Path) -> io::Result<PathBuf> {
    let aside = folder.join(BAD_NOTE);
    files::replace(&folder.join(NOTE), &aside).map(|()| aside)
}

/// Writes down that there is a copy. A power cut leaves this note or the one before it.
pub fn note<T: Serialize>(folder: &Path, copied: &Copied<T>) -> io::Result<()> {
    let new = folder.join(NEW_NOTE);
    let mut file = File::create(&new)?;
    file.write_all(&serde_json::to_vec(copied)?)?;
    file.sync_all()?;
    drop(file);
    files::replace(&new, &folder.join(NOTE))
}

/// Deletes the copy, and then what was written down of it. What took its name since stays: then
/// this is `false`.
pub fn forget<T>(folder: &Path, copied: &Copied<T>) -> io::Result<bool> {
    let is_it = match File::open(&copied.file) {
        Ok(file) => files::identity(&file)? == copied.identity,
        Err(error) if error.kind() == io::ErrorKind::NotFound => true,
        Err(error) => return Err(error),
    };
    if is_it {
        gone(fs::remove_file(&copied.file))?;
    }
    if let Some(own) = copied.file.parent().filter(|_| copied.made_folder) {
        // Not with something in it that is not hideCore's.
        let _ = fs::remove_dir(own);
    }
    gone(fs::remove_file(folder.join(NOTE)))?;
    Ok(is_it)
}

/// Opens the copy to write to it, and nothing else that has its name.
fn open<T>(copied: &Copied<T>) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&copied.file)?;
    if files::identity(&file)? != copied.identity {
        return Err(io::Error::other("another file has taken the copy's place"));
    }
    Ok(file)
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
        self.says(ROOM, SOON)
    }

    /// The same, once ext4 has gone through every file and folder, though not through what is in
    /// the files.
    pub fn look(&self) -> io::Result<Room> {
        self.says(LOOK, WALKS)
    }

    fn says(&self, what: &str, within: Duration) -> io::Result<Room> {
        let ended = self.wsl.run(self.looks(what)?, within, |_| Ok(()))?;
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

    /// Makes an empty file for a copy of the disk in `folder`, and writes down that it is there.
    /// It has every volume in it, so nobody but the user may read it.
    pub fn new_copy<T: Serialize>(&self, folder: &Path, before: T) -> io::Result<Copied<T>> {
        let made_folder = !folder.exists();
        fs::create_dir_all(folder)?;
        let copied = self.make_copy(folder, made_folder, before);
        if copied.is_err() && made_folder {
            let _ = fs::remove_dir(folder);
        }
        copied
    }

    fn make_copy<T: Serialize>(
        &self,
        folder: &Path,
        made_folder: bool,
        before: T,
    ) -> io::Result<Copied<T>> {
        // In hideCore's own folder it has the rights of the disk.
        let is_beside = folder.parent() == Some(&self.folder);
        let is_ours = made_folder || folder.file_name() == Some(COPY_FOLDER.as_ref());
        // A drive that keeps no rights is one that the user has named.
        if !is_beside && is_ours && files::keeps_rights(folder)? {
            files::only_users(folder)?;
        }
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let now = now.unwrap_or_default().as_millis();
        let path = folder.join(format!("{COPY}{now}.vhdx"));
        let file = if is_beside {
            File::create_new(&path)?
        } else {
            files::new_private_file(&path)?
        };
        let copied = files::identity(&file).and_then(|identity| {
            let copied = Copied {
                file: path.clone(),
                identity,
                made_folder,
                stage: Stage::Copying,
                before,
            };
            note(&self.folder, &copied)?;
            Ok(copied)
        });
        drop(file);
        if copied.is_err() {
            let _ = fs::remove_file(&path);
        }
        copied
    }

    /// Copies the disk of a distribution that has ended to the file that was made for it.
    /// `tell` hears how many bytes are done, and of how many.
    pub fn copy<T>(
        &self,
        copied: &mut Copied<T>,
        tell: &mut dyn FnMut(u64, u64),
    ) -> io::Result<()> {
        // WSL holds it open for minutes more, and lets others read.
        let mut from = File::open(self.disk())?;
        let total = from.metadata()?.len();
        let mut to = open(copied)?;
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
        to.sync_all()?;
        // Windows does not promise for FAT that a file keeps its number.
        copied.identity = files::identity(&to)?;
        Ok(())
    }

    /// Compares a copy with the disk, and puts right what differs. How many pieces did: only
    /// once that is none is it a copy. The distribution ends some seconds after WSL has said
    /// that it did, and writes until then.
    pub fn compare<T>(
        &self,
        copied: &Copied<T>,
        tell: &mut dyn FnMut(u64, u64),
    ) -> io::Result<usize> {
        let mut from = File::open(self.disk())?;
        let mut copy = open(copied)?;
        let total = from.metadata()?.len();
        copy.set_len(total)?;
        let (mut piece, mut same) = (Vec::new(), Vec::new());
        let (mut done, mut differ) = (0, 0);
        while done < total {
            for (file, piece) in [(&mut from, &mut piece), (&mut copy, &mut same)] {
                piece.clear();
                file.take(PIECE as u64).read_to_end(piece)?;
            }
            if piece.is_empty() {
                return Err(io::Error::other(
                    "hideCore's disk changed while it was compared",
                ));
            }
            if piece != same {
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
