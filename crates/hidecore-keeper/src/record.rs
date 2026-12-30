//! What is kept, and the [`Keeper`] that all places share.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use hidecore_peers::key::{InMemory, Key};
use hidecore_peers::pairs::{Found, Keeper};
use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;

/// No `Debug`: it may have the key in it.
#[derive(Serialize, Deserialize)]
pub(crate) struct Record {
    version: u32,
    #[serde(flatten)]
    pub held: Held,
    pub computer: String,
    pub newest: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Held {
    /// PKCS #8, in base64.
    Key(String),
    /// The name of a key that the chip has.
    #[cfg_attr(not(windows), allow(dead_code))]
    Chip(String),
}

impl Record {
    pub fn new(held: Held, computer: &str, newest: u64) -> Self {
        Self {
            version: VERSION,
            held,
            computer: computer.into(),
            newest,
        }
    }
}

/// What serde says of a text that is none may quote it, key and all. So it is not passed on.
pub(crate) fn unreadable() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "What was kept as the key of this computer cannot be read.",
    )
}

/// One place that keeps a record.
pub(crate) trait Store: Send + Sync {
    /// `None` only if it is certain that nothing is there.
    fn load(&self) -> io::Result<Option<Record>>;
    fn save(&self, record: &Record) -> io::Result<()>;

    /// A new key, and what to keep of it.
    fn make_key(&self) -> io::Result<(Arc<dyn Key>, Held)> {
        let (key, kept) = InMemory::new()?;
        Ok((Arc::new(key), Held::Key(BASE64_STANDARD.encode(kept))))
    }

    fn open(&self, held: &Held) -> io::Result<Arc<dyn Key>> {
        match held {
            Held::Key(text) => {
                let kept = BASE64_STANDARD.decode(text).map_err(|_| unreadable())?;
                Ok(Arc::new(InMemory::from_kept(&kept)?))
            }
            Held::Chip(_) => Err(unreadable()),
        }
    }

    /// The number never goes down: one that comes late does not undo a newer one.
    fn remember(&self, newest: u64) -> io::Result<()> {
        let Some(mut record) = self.load()? else {
            return Err(io::Error::other("The key of this computer is gone."));
        };
        if newest <= record.newest {
            return Ok(());
        }
        record.newest = newest;
        self.save(&record)
    }
}

/// A place that only takes and gives bytes: the record is a small JSON.
pub(crate) trait Bytes: Send + Sync {
    fn read(&self) -> io::Result<Option<Vec<u8>>>;
    fn write(&self, whole: &[u8]) -> io::Result<()>;
}

impl<B: Bytes> Store for B {
    fn load(&self) -> io::Result<Option<Record>> {
        let Some(whole) = self.read()? else {
            return Ok(None);
        };
        let record: Record = serde_json::from_slice(&whole).map_err(|_| unreadable())?;
        if record.version != VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The key of this computer was kept by a newer hideCore.",
            ));
        }
        Ok(Some(record))
    }

    fn save(&self, record: &Record) -> io::Result<()> {
        self.write(&serde_json::to_vec(record)?)
    }
}

pub(crate) struct Recorded<S> {
    store: S,
    /// Reading and writing back are one step.
    turn: Mutex<()>,
}

impl<S: Store> Recorded<S> {
    pub fn new(store: S) -> Self {
        Self {
            store,
            turn: Mutex::new(()),
        }
    }
}

impl<S: Store> Keeper for Recorded<S> {
    fn find(&self) -> io::Result<Option<Found>> {
        let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(record) = self.store.load()? else {
            return Ok(None);
        };
        Ok(Some(Found {
            key: self.store.open(&record.held)?,
            computer: record.computer,
            newest: record.newest,
        }))
    }

    fn make(&self, computer: &str) -> io::Result<Arc<dyn Key>> {
        let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        let (key, held) = self.store.make_key()?;
        self.store.save(&Record::new(held, computer, 0))?;
        Ok(key)
    }

    fn remember(&self, newest: u64) -> io::Result<()> {
        let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        self.store.remember(newest)
    }
}
