//! Windows: the security chip, which signs and never gives the key out. Without one, a
//! file that Windows' data protection encrypts. What is known beside the key is in the
//! user's part of the registry, which Windows holds while the user is there.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use hidecore_peers::key::{InMemory, Key, PublicKey};
use hidecore_platform::files;
use hidecore_platform::windows::keys::{self, ChipKey};
use ring::digest;
use windows_registry::{CURRENT_USER, LOCAL_MACHINE};

use crate::record::{Held, Record, Recorded, Store, unreadable};
use crate::{Error, Kept, Place, der, within};

/// The key's name in the chip.
const NAME: &str = "hideCore computers";
const KEY: &str = r"Software\hideCore\Computers";
const FILE: &str = "key.protected";
/// `ERROR_FILE_NOT_FOUND`, as the registry says it.
const NOT_FOUND: u32 = 0x8007_0002;

/// What the registry has beside the key. `Place` is written last: without it there is
/// nothing.
struct Entry {
    place: Place,
    computer: String,
    newest: u64,
}

/// The registry's error has no name of its own to be taken by.
fn said<T>(result: windows_registry::Result<T>) -> io::Result<T> {
    result.map_err(|error| io::Error::other(format!("The registry says: {error}")))
}

/// `None` where nothing is there, and only there.
fn there<T>(result: windows_registry::Result<T>) -> io::Result<Option<T>> {
    match result {
        Err(error) if error.code().0 as u32 == NOT_FOUND => Ok(None),
        result => said(result).map(Some),
    }
}

/// `None` only if nothing was ever written under `key`.
fn entry(key: &str) -> io::Result<Option<Entry>> {
    let Some(key) = there(CURRENT_USER.open(key))? else {
        return Ok(None);
    };
    let Some(place) = there(key.get_string("Place"))? else {
        return Ok(None);
    };
    let place = match place.as_str() {
        "chip" => Place::Chip,
        "data-protection" => Place::DataProtection,
        _ => return Err(unreadable()),
    };
    Ok(Some(Entry {
        place,
        computer: said(key.get_string("Computer"))?,
        newest: said(key.get_u64("Newest"))?,
    }))
}

struct Windows {
    folder: PathBuf,
    /// Where a new key goes, and the one that is there is.
    place: Place,
    /// The registry's, and the chip's name. Tests have their own.
    registry: &'static str,
    name: &'static str,
}

/// A key in the chip. Its handle is opened once.
struct InChip {
    chip: Arc<ChipKey>,
    public: PublicKey,
}

impl InChip {
    fn new(chip: ChipKey) -> io::Result<Self> {
        let chip = Arc::new(chip);
        let point = chip.clone();
        let point = within(move || point.public_point())?;
        let public = PublicKey::from_point(&point).ok_or_else(unreadable)?;
        Ok(Self { chip, public })
    }
}

impl fmt::Debug for InChip {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "the key of {:?} in the chip", self.public)
    }
}

impl Key for InChip {
    fn public(&self) -> PublicKey {
        self.public
    }

    fn sign(&self, message: &[u8]) -> io::Result<Vec<u8>> {
        let hash = digest::digest(&digest::SHA256, message);
        let hash: [u8; 32] = hash.as_ref().try_into().map_err(io::Error::other)?;
        let chip = self.chip.clone();
        within(move || chip.sign(&hash)).map(|two| der::signature(&two))
    }
}

impl Store for Windows {
    fn load(&self) -> io::Result<Option<Record>> {
        let Some(entry) = entry(self.registry)? else {
            return Ok(None);
        };
        let held = match entry.place {
            Place::Chip => {
                let name = self.name;
                if within(move || keys::open_chip_key(name))?.is_none() {
                    return Ok(None);
                }
                Held::Chip(name.into())
            }
            _ => {
                let sealed = match std::fs::read(self.folder.join(FILE)) {
                    Ok(sealed) => sealed,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                    Err(error) => return Err(error),
                };
                let plain = within(move || keys::unprotect(&sealed))?;
                Held::Key(BASE64_STANDARD.encode(plain))
            }
        };
        Ok(Some(Record::new(held, &entry.computer, entry.newest)))
    }

    fn save(&self, record: &Record) -> io::Result<()> {
        let key = said(CURRENT_USER.create(self.registry))?;
        // Until all is there, there is nothing.
        there(key.remove_value("Place"))?;
        let place = match &record.held {
            Held::Chip(_) => "chip",
            Held::Key(text) => {
                let plain = BASE64_STANDARD.decode(text).map_err(|_| unreadable())?;
                let sealed = within(move || keys::protect(&plain))?;
                files::write_private(&self.folder.join(FILE), &sealed)?;
                "data-protection"
            }
        };
        said(key.set_string("Computer", &record.computer))?;
        said(key.set_u64("Newest", record.newest))?;
        said(key.set_string("Place", place))
    }

    fn make_key(&self) -> io::Result<(Arc<dyn Key>, Held)> {
        if self.place == Place::Chip {
            let name = self.name;
            let chip = within(move || keys::make_chip_key(name))?;
            return Ok((Arc::new(InChip::new(chip)?), Held::Chip(name.into())));
        }
        let (key, kept) = InMemory::new()?;
        Ok((Arc::new(key), Held::Key(BASE64_STANDARD.encode(kept))))
    }

    fn open(&self, held: &Held) -> io::Result<Arc<dyn Key>> {
        match held {
            Held::Chip(name) if name == self.name => {
                let name = self.name;
                let chip = within(move || keys::open_chip_key(name))?;
                let chip = chip.ok_or_else(unreadable)?;
                Ok(Arc::new(InChip::new(chip)?))
            }
            Held::Chip(_) => Err(unreadable()),
            Held::Key(text) => {
                let kept = BASE64_STANDARD.decode(text).map_err(|_| unreadable())?;
                Ok(Arc::new(InMemory::from_kept(&kept)?))
            }
        }
    }

    /// Only the number: the key stays as it is.
    fn remember(&self, newest: u64) -> io::Result<()> {
        let Some(entry) = entry(self.registry)? else {
            return Err(io::Error::other("The key of this computer is gone."));
        };
        if newest > entry.newest {
            let key = said(CURRENT_USER.create(self.registry))?;
            said(key.set_u64("Newest", newest))?;
        }
        Ok(())
    }
}

pub(crate) fn find(folder: &Path, _file_is_all_right: bool) -> Result<Kept, Error> {
    // The one that has a key goes on. Only a first key looks for a chip.
    let place = match entry(KEY)? {
        Some(entry) => entry.place,
        None if within(|| Ok(keys::chip_makes_keys()))? => Place::Chip,
        None => Place::DataProtection,
    };
    Ok(Kept {
        place,
        keeper: Arc::new(Recorded::new(Windows {
            folder: folder.into(),
            place,
            registry: KEY,
            name: NAME,
        })),
    })
}

/// The installation's ID.
pub(crate) fn this_computer() -> io::Result<String> {
    let key = said(LOCAL_MACHINE.open(r"SOFTWARE\Microsoft\Cryptography"))?;
    let id = said(key.get_string("MachineGuid"))?;
    if id.is_empty() {
        return Err(io::Error::other("This computer has no ID of its own."));
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use hidecore_peers::pairs::Keeper;

    use super::*;

    fn all_of_it(place: Place, registry: &'static str) {
        let folder = tempfile::tempdir().unwrap();
        let keeper = Recorded::new(Windows {
            folder: folder.path().into(),
            place,
            registry,
            name: "hideCore test",
        });
        let key = keeper.make("here").unwrap();
        keeper.remember(7).unwrap();
        keeper.remember(3).unwrap();
        let found = keeper.find().unwrap().unwrap();
        assert_eq!((found.computer.as_str(), found.newest), ("here", 7));
        assert_eq!(found.key.public(), key.public());
        let signature = found.key.sign(b"what").unwrap();
        assert!(key.public().signed(b"what", &signature));
        CURRENT_USER.remove_tree(registry).unwrap();
        assert!(keeper.find().unwrap().is_none());
    }

    #[test]
    #[ignore = "writes into the registry of whoever runs it"]
    fn data_protection() {
        all_of_it(Place::DataProtection, r"Software\hideCore\Test protection");
    }

    /// The key stays in the chip under its test name.
    #[test]
    #[ignore = "makes a key in the security chip and writes into the registry"]
    fn the_chip() {
        assert!(keys::chip_makes_keys());
        all_of_it(Place::Chip, r"Software\hideCore\Test chip");
    }
}
