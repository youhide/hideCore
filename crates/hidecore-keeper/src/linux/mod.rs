//! Linux has no one keeper that all have: systemd-creds, else the user's keyring, else, if
//! the user says so, a file. A note in the folder says which one has the key, and that
//! one goes on being used. One that cannot be reached is an error, never a new key
//! somewhere else.

mod creds;
mod ring;
#[cfg(test)]
mod tests;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ::ring::hmac;
use hidecore_platform::files;

use self::creds::Creds;
use self::ring::{Reading, Ring, Secrets};
use crate::record::{Bytes, Recorded};
use crate::{Error, Kept, Missing, Place};

/// The note, the key that systemd-creds encrypted, and the key in a file.
const NOTE: &str = "place";
const CREDENTIAL: &str = "key.cred";
const FILE: &str = "key.json";

/// What this computer has to keep a key with.
struct System {
    creds: Creds,
    ring: Arc<dyn Ring>,
}

pub(crate) fn find(folder: &Path, file_is_all_right: bool) -> Result<Kept, Error> {
    System {
        creds: Creds::of_this_computer(),
        ring: Arc::new(Secrets),
    }
    .find(folder, file_is_all_right)
}

impl System {
    fn find(self, folder: &Path, file_is_all_right: bool) -> Result<Kept, Error> {
        let place = self.choose(folder, file_is_all_right)?;
        let folder = folder.to_path_buf();
        let keeper: Arc<dyn crate::Keeper> = match place {
            Place::SystemdCreds => Arc::new(Recorded::new(Sealed {
                creds: self.creds,
                folder,
            })),
            Place::Keyring => Arc::new(Recorded::new(InRing {
                ring: self.ring,
                folder,
            })),
            _ => Arc::new(Recorded::new(InFile { folder })),
        };
        Ok(Kept { place, keeper })
    }

    fn choose(&self, folder: &Path, file_is_all_right: bool) -> Result<Place, Error> {
        let sealed = folder.join(CREDENTIAL).try_exists()?;
        let noted = noted(folder)?;
        match noted {
            Some(Place::Keyring) => match self.ring.read()? {
                Reading::Kept(_) => return Ok(Place::Keyring),
                Reading::Locked => return Err(Missing::Locked.into()),
                Reading::Absent => {
                    return Err(io::Error::other(
                        "The key of this computer is in a keyring, and none answers.",
                    )
                    .into());
                }
                // It was taken out: there is none, and the best place is chosen anew.
                Reading::Nothing => {}
            },
            Some(Place::File) if folder.join(FILE).try_exists()? => {
                if !file_is_all_right {
                    return Err(io::Error::other(
                        "The key of this computer is in a file, which was not allowed.",
                    )
                    .into());
                }
                return Ok(Place::File);
            }
            _ => {}
        }
        let usable = self.creds.usable()?;
        if sealed {
            if !usable {
                return Err(io::Error::other(
                    "The key of this computer was encrypted by systemd-creds, which cannot \
                     be used now.",
                )
                .into());
            }
            return Ok(Place::SystemdCreds);
        }
        let reading = match self.ring.read() {
            // A key that is there goes on being used, also without its note.
            Ok(Reading::Kept(_)) => return Ok(Place::Keyring),
            _ if usable => return Ok(Place::SystemdCreds),
            reading => reading?,
        };
        match reading {
            Reading::Nothing | Reading::Kept(_) => Ok(Place::Keyring),
            Reading::Locked => Err(Missing::Locked.into()),
            Reading::Absent if file_is_all_right => Ok(Place::File),
            Reading::Absent => Err(Missing::None.into()),
        }
    }
}

fn noted(folder: &Path) -> io::Result<Option<Place>> {
    match fs::read_to_string(folder.join(NOTE)) {
        Ok(text) => match text.trim() {
            "systemd-creds" => Ok(Some(Place::SystemdCreds)),
            "keyring" => Ok(Some(Place::Keyring)),
            "file" => Ok(Some(Place::File)),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The note of where the key of this computer is cannot be read.",
            )),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Before the key is put there: a note of a place without a key says nothing, and a key
/// without a note would be looked for.
fn note(folder: &Path, place: &str) -> io::Result<()> {
    files::write_private(&folder.join(NOTE), place.as_bytes())
}

/// `None` only if there is no such file.
fn read(file: PathBuf) -> io::Result<Option<Vec<u8>>> {
    match fs::read(file) {
        Ok(whole) => Ok(Some(whole)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

struct Sealed {
    creds: Creds,
    folder: PathBuf,
}

impl Bytes for Sealed {
    fn read(&self) -> io::Result<Option<Vec<u8>>> {
        let Some(sealed) = read(self.folder.join(CREDENTIAL))? else {
            return Ok(None);
        };
        self.creds.decrypt(&sealed).map(Some)
    }

    fn write(&self, whole: &[u8]) -> io::Result<()> {
        note(&self.folder, "systemd-creds")?;
        let sealed = self.creds.encrypt(whole)?;
        files::write_private(&self.folder.join(CREDENTIAL), &sealed)
    }
}

struct InRing {
    ring: Arc<dyn Ring>,
    folder: PathBuf,
}

impl Bytes for InRing {
    fn read(&self) -> io::Result<Option<Vec<u8>>> {
        match self.ring.read()? {
            Reading::Kept(whole) => Ok(Some(whole)),
            Reading::Nothing => Ok(None),
            Reading::Locked => Err(io::Error::other(Missing::Locked.to_string())),
            Reading::Absent => Err(io::Error::other("No keyring answers.")),
        }
    }

    fn write(&self, whole: &[u8]) -> io::Result<()> {
        note(&self.folder, "keyring")?;
        self.ring.write(whole)
    }
}

struct InFile {
    folder: PathBuf,
}

impl Bytes for InFile {
    fn read(&self) -> io::Result<Option<Vec<u8>>> {
        read(self.folder.join(FILE))
    }

    fn write(&self, whole: &[u8]) -> io::Result<()> {
        note(&self.folder, "file")?;
        files::write_private(&self.folder.join(FILE), whole)
    }
}

/// The installation's ID, hashed with a word of ours, as systemd says to use it: the ID
/// itself is not for programs to pass on.
pub(crate) fn this_computer() -> io::Result<String> {
    hashed(&fs::read_to_string("/etc/machine-id")?)
}

fn hashed(id: &str) -> io::Result<String> {
    let id = id.trim();
    if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(io::Error::other("This computer has no ID of its own."));
    }
    let key = hmac::Key::new(hmac::HMAC_SHA256, id.as_bytes());
    let tag = hmac::sign(&key, b"hideCore computers");
    Ok(tag
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}
