//! Who is paired with this computer, as it stands on the disk (ADR 0045, 7).
//!
//! The key is with the system's [`Keeper`]. The list is a file in the user's home folder, which a
//! container may have been given. So it is signed with the key, and has a number: the keeper
//! remembers the newest, and an older list, put back, does not count.

use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::key::{Key, PublicKey};
use crate::tls::Whom;

/// Goes before what is signed, so that no signature for a list is one for anything else.
const LABEL: &[u8] = b"hidecore list of pairs 1\n";

/// Where a system keeps the key. It never asks the user anything: if it would have
/// to, that is an error.
pub trait Keeper: Send + Sync {
    /// `None` only if there is no key. That one cannot be had now is an error, for
    /// else a new one would take its place.
    fn find(&self) -> io::Result<Option<Found>>;
    /// Makes a key in the place of any other, with nothing remembered.
    fn make(&self, computer: &str) -> io::Result<Arc<dyn Key>>;
    /// Remembers the newest list's number.
    fn remember(&self, newest: u64) -> io::Result<()>;
}

/// What a keeper has.
#[derive(Debug, Clone)]
pub struct Found {
    pub key: Arc<dyn Key>,
    /// The computer that it was made on.
    pub computer: String,
    pub newest: u64,
}

/// What a computer may do on this one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum May {
    /// Builds, and takes back what it built.
    #[default]
    Build,
    /// Everything that this computer's Docker can do.
    All,
}

/// What the user of this computer gave another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Rights {
    pub may: May,
    /// Its builds reach private networks too.
    pub private_networks: bool,
}

impl Rights {
    /// Whether something is missing in these that is in `others`.
    fn lack_some_of(self, others: Self) -> bool {
        (self.may == May::Build && others.may == May::All)
            || (!self.private_networks && others.private_networks)
    }
}

/// A computer that may use this one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Guest {
    pub key: PublicKey,
    pub name: String,
    pub rights: Rights,
}

/// A computer that this one may use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Builder {
    pub key: PublicKey,
    pub name: String,
    /// Where it was found, and where its user or this one says that it is.
    pub at: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct List {
    pub guests: Vec<Guest>,
    pub builders: Vec<Builder>,
}

#[derive(Serialize, Deserialize)]
struct Numbered {
    number: u64,
    #[serde(flatten)]
    list: List,
}

#[derive(Serialize, Deserialize)]
struct OnDisk {
    list: String,
    signature: String,
}

/// What was found when it was opened, for the user to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opened {
    AsBefore,
    /// There was no key.
    New,
    /// The key was made on another computer, of which this one is a copy. There
    /// is a new one, and no pairs.
    Copied,
    /// The list is gone, is an old one, or was changed by somebody else. There are no pairs.
    NotOurs,
}

/// The guests that are let in just now, and by which key of this computer's they know it.
#[derive(Debug, Clone)]
struct In {
    own: PublicKey,
    guests: HashMap<PublicKey, Rights>,
}

impl In {
    fn of(key: &Arc<dyn Key>, list: &List) -> Arc<Self> {
        let rights = |guest: &Guest| (guest.key, guest.rights);
        Arc::new(Self {
            own: key.public(),
            guests: list.guests.iter().map(rights).collect(),
        })
    }
}

#[derive(Debug, Clone)]
pub struct Known(watch::Receiver<Arc<In>>);

impl Known {
    pub fn rights(&self, key: &PublicKey) -> Option<Rights> {
        self.0.borrow().guests.get(key).copied()
    }

    /// Waits until this one has not these rights any more: it was removed, or has others.
    pub async fn ended(&self, key: &PublicKey, rights: Rights) {
        let mut now = self.0.clone();
        // An error means that nobody can add or remove any more, for hideCore ends.
        let _ = now
            .wait_for(|now| now.guests.get(key) != Some(&rights))
            .await;
    }

    /// Waits until this computer has another key than `own`.
    pub async fn renewed(&self, own: PublicKey) {
        let mut now = self.0.clone();
        let _ = now.wait_for(|now| now.own != own).await;
    }
}

impl Whom for Known {
    fn may(&self, key: &PublicKey) -> bool {
        self.rights(key).is_some()
    }
}

pub struct Pairs {
    keeper: Arc<dyn Keeper>,
    file: PathBuf,
    state: Mutex<State>,
    now: watch::Sender<Arc<In>>,
}

struct State {
    key: Arc<dyn Key>,
    /// What counts, also where the disk did not take it.
    list: List,
    /// The highest that a list ever had, also one that did not come to count: no two have
    /// the same.
    number: u64,
}

impl Pairs {
    /// `computer` is what tells this computer from a copy of it.
    pub fn open(
        keeper: Arc<dyn Keeper>,
        file: &Path,
        computer: &str,
    ) -> io::Result<(Self, Opened)> {
        let (key, Numbered { number, list }, opened) = match keeper.find()? {
            Some(found) if found.computer == computer => match read(file, &found) {
                Ok(list) => {
                    // It ended between the disk and the keeper. The list before this one
                    // would count as well until the keeper knows.
                    if list.number > found.newest {
                        keeper.remember(list.number)?;
                    }
                    (found.key, list, Opened::AsBefore)
                }
                Err(error) => {
                    log::warn!("the list of paired computers does not count: {error}");
                    let none = Numbered {
                        number: found.newest,
                        list: List::default(),
                    };
                    (found.key, none, Opened::NotOurs)
                }
            },
            found => {
                let opened = found.map_or(Opened::New, |_| Opened::Copied);
                let none = Numbered {
                    number: 0,
                    list: List::default(),
                };
                (keeper.make(computer)?, none, opened)
            }
        };
        let now = watch::Sender::new(In::of(&key, &list));
        let pairs = Self {
            keeper,
            file: file.to_path_buf(),
            state: Mutex::new(State { key, list, number }),
            now,
        };
        Ok((pairs, opened))
    }

    pub fn key(&self) -> Arc<dyn Key> {
        self.lock().key.clone()
    }

    pub fn list(&self) -> List {
        self.lock().list.clone()
    }

    pub fn known(&self) -> Known {
        Known(self.now.subscribe())
    }

    /// Lets a guest in that was paired while this computer had the key `own`.
    pub fn let_in(&self, own: PublicKey, guest: Guest) -> io::Result<()> {
        let mut state = self.lock();
        if state.key.public() != own {
            return Err(io::Error::other("this computer has a new key by now"));
        }
        let mut list = state.list.clone();
        list.guests.retain(|other| other.key != guest.key);
        list.guests.push(guest);
        self.add(&mut state, list)
    }

    /// Changes what a guest may. What it loses, it loses at once, also if the disk does not take it.
    pub fn give(&self, key: &PublicKey, rights: Rights) -> io::Result<()> {
        let mut state = self.lock();
        let mut list = state.list.clone();
        let guest = list.guests.iter_mut().find(|guest| guest.key == *key);
        let guest = guest.ok_or_else(|| io::Error::other("this computer is not paired"))?;
        let loses = rights.lack_some_of(guest.rights);
        guest.rights = rights;
        if loses {
            self.take_away(&mut state, list)
        } else {
            self.add(&mut state, list)
        }
    }

    pub fn add_builder(&self, builder: Builder) -> io::Result<()> {
        let mut state = self.lock();
        let mut list = state.list.clone();
        list.builders.retain(|other| other.key != builder.key);
        list.builders.push(builder);
        self.add(&mut state, list)
    }

    /// Takes a computer out, in whichever part it is. It is out at once, also if the disk does
    /// not take it: that is then said, for it would be back after a new start.
    pub fn remove(&self, key: &PublicKey) -> io::Result<()> {
        let mut state = self.lock();
        let mut list = state.list.clone();
        list.guests.retain(|guest| guest.key != *key);
        list.builders.retain(|builder| builder.key != *key);
        self.take_away(&mut state, list)
    }

    /// A new key for this computer. Nobody knows it, so all pairs are gone, and a
    /// [`Door`](crate::door::Door) with the old one ends.
    pub fn renew(&self, computer: &str) -> io::Result<()> {
        let mut state = self.lock();
        self.count(&mut state, List::default());
        state.key = self.keeper.make(computer)?;
        self.take_away(&mut state, List::default())
    }

    /// First the disk, and only then it counts.
    fn add(&self, state: &mut State, list: List) -> io::Result<()> {
        if let Err(error) = self.write(state, &list) {
            // It may be on the disk, and would count after a new start.
            let before = state.list.clone();
            if let Err(error) = self.write(state, &before) {
                log::warn!("the list of paired computers was not put back: {error}");
            }
            return Err(error);
        }
        self.count(state, list);
        Ok(())
    }

    /// First it counts, whatever the disk says.
    fn take_away(&self, state: &mut State, list: List) -> io::Result<()> {
        self.count(state, list.clone());
        self.write(state, &list)
    }

    fn count(&self, state: &mut State, list: List) {
        self.now.send_replace(In::of(&state.key, &list));
        state.list = list;
    }

    fn write(&self, state: &mut State, list: &List) -> io::Result<()> {
        state.number += 1;
        let text = serde_json::to_string(&Numbered {
            number: state.number,
            list: list.clone(),
        })?;
        let signature = state.key.sign(&[LABEL, text.as_bytes()].concat())?;
        let whole = serde_json::to_vec(&OnDisk {
            list: text,
            signature: BASE64_STANDARD.encode(signature),
        })?;
        replace(&self.file, &whole)?;
        self.keeper.remember(state.number)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn read(file: &Path, found: &Found) -> io::Result<Numbered> {
    let bad = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what);
    let whole = match std::fs::read(file) {
        // Nothing was ever written.
        Err(error) if error.kind() == io::ErrorKind::NotFound && found.newest == 0 => {
            return Ok(Numbered {
                number: 0,
                list: List::default(),
            });
        }
        whole => whole?,
    };
    let whole: OnDisk = serde_json::from_slice(&whole)?;
    let signature = BASE64_STANDARD.decode(&whole.signature);
    let signature = signature.map_err(|_| bad("its signature is none"))?;
    let signed = [LABEL, whole.list.as_bytes()].concat();
    if !found.key.public().signed(&signed, &signature) {
        return Err(bad("this computer did not sign it"));
    }
    let list: Numbered = serde_json::from_str(&whole.list)?;
    if list.number < found.newest {
        return Err(bad("it is an old one"));
    }
    Ok(list)
}

/// Either the old file or the new one is there, whenever it ends.
fn replace(file: &Path, whole: &[u8]) -> io::Result<()> {
    let beside = file.with_extension("new");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut new = options.open(&beside)?;
    new.write_all(whole)?;
    new.sync_all()?;
    drop(new);
    std::fs::rename(&beside, file)
}

/// A keeper that forgets with the program, for tests.
#[derive(Default)]
pub struct Forgetful(Mutex<Option<Found>>);

impl Keeper for Forgetful {
    fn find(&self) -> io::Result<Option<Found>> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }

    fn make(&self, computer: &str) -> io::Result<Arc<dyn Key>> {
        let key: Arc<dyn Key> = Arc::new(crate::key::InMemory::new()?.0);
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(Found {
            key: key.clone(),
            computer: computer.into(),
            newest: 0,
        });
        Ok(key)
    }

    fn remember(&self, newest: u64) -> io::Result<()> {
        if let Some(found) = &mut *self.0.lock().unwrap_or_else(PoisonError::into_inner) {
            found.newest = newest;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key::InMemory;

    fn guest(name: &str) -> Guest {
        Guest {
            key: InMemory::new().unwrap().0.public(),
            name: name.into(),
            rights: Rights::default(),
        }
    }

    impl Pairs {
        fn pair(&self, guest: Guest) -> io::Result<()> {
            self.let_in(self.key().public(), guest)
        }
    }

    struct Setup {
        folder: tempfile::TempDir,
        keeper: Arc<Forgetful>,
    }

    impl Setup {
        fn new() -> Self {
            Self {
                folder: tempfile::tempdir().unwrap(),
                keeper: Arc::default(),
            }
        }

        fn file(&self) -> PathBuf {
            self.folder.path().join("pairs.json")
        }

        fn open(&self) -> (Pairs, Opened) {
            Pairs::open(self.keeper.clone(), &self.file(), "this").unwrap()
        }
    }

    #[test]
    fn pairs_are_there_after_a_new_start() {
        let setup = Setup::new();
        let (pairs, opened) = setup.open();
        assert_eq!(opened, Opened::New);
        let laptop = guest("laptop");
        pairs.pair(laptop.clone()).unwrap();
        assert_eq!(pairs.known().rights(&laptop.key), Some(Rights::default()));
        let (again, opened) = setup.open();
        assert_eq!(opened, Opened::AsBefore);
        assert_eq!(again.list(), pairs.list());
        assert_eq!(again.key().public(), pairs.key().public());
        assert_eq!(again.known().rights(&laptop.key), Some(Rights::default()));
    }

    #[test]
    fn a_list_put_back_lets_nobody_in() {
        let setup = Setup::new();
        let (pairs, _) = setup.open();
        let lost = guest("lost laptop");
        pairs.pair(lost.clone()).unwrap();
        let old = std::fs::read(setup.file()).unwrap();
        pairs.remove(&lost.key).unwrap();
        std::fs::write(setup.file(), old).unwrap();
        let (again, opened) = setup.open();
        assert_eq!(opened, Opened::NotOurs);
        assert_eq!(again.known().rights(&lost.key), None);
        // What is written next counts again.
        again.pair(guest("other")).unwrap();
        let (last, opened) = setup.open();
        assert_eq!((opened, last.list().guests.len()), (Opened::AsBefore, 1));
    }

    #[test]
    fn a_list_that_was_changed_lets_nobody_in() {
        let setup = Setup::new();
        let (pairs, _) = setup.open();
        let laptop = guest("laptop");
        pairs.pair(laptop.clone()).unwrap();
        let ours = std::fs::read_to_string(setup.file()).unwrap();
        let theirs = ours.replace("\\\"build\\\"", "\\\"all\\\"");
        assert_ne!(ours, theirs);
        for whole in [&theirs[..], "", "{}", "[1]"] {
            std::fs::write(setup.file(), whole).unwrap();
            let (again, opened) = setup.open();
            assert_eq!(opened, Opened::NotOurs, "{whole}");
            assert_eq!(again.known().rights(&laptop.key), None);
        }
        std::fs::remove_file(setup.file()).unwrap();
        assert_eq!(setup.open().1, Opened::NotOurs);
    }

    #[test]
    fn a_copy_of_a_computer_has_a_key_of_its_own_and_no_pairs() {
        let setup = Setup::new();
        let (pairs, _) = setup.open();
        let laptop = guest("laptop");
        pairs.pair(laptop.clone()).unwrap();
        let (copy, opened) = Pairs::open(setup.keeper.clone(), &setup.file(), "that").unwrap();
        assert_eq!(opened, Opened::Copied);
        assert_ne!(copy.key().public(), pairs.key().public());
        assert_eq!(copy.known().rights(&laptop.key), None);
    }

    #[test]
    fn a_keeper_that_is_locked_gets_no_new_key() {
        struct Locked;
        impl Keeper for Locked {
            fn find(&self) -> io::Result<Option<Found>> {
                Err(io::ErrorKind::PermissionDenied.into())
            }
            fn make(&self, _: &str) -> io::Result<Arc<dyn Key>> {
                panic!("a new key would take the old one's place")
            }
            fn remember(&self, _: u64) -> io::Result<()> {
                unreachable!()
            }
        }
        assert!(Pairs::open(Arc::new(Locked), Path::new("/nowhere"), "this").is_err());
    }

    /// Has the next writes fail, as a full disk does or a container with the folder.
    fn block(setup: &Setup, yes: bool) {
        let beside = setup.file().with_extension("new");
        if yes {
            std::fs::create_dir(beside).unwrap();
        } else {
            std::fs::remove_dir(beside).unwrap();
        }
    }

    #[test]
    fn who_is_removed_is_out_and_stays_out_also_if_the_disk_does_not_take_it() {
        let setup = Setup::new();
        let (pairs, _) = setup.open();
        let (laptop, limited) = (guest("laptop"), guest("limited"));
        pairs.pair(laptop.clone()).unwrap();
        pairs.pair(limited.clone()).unwrap();
        let all = Rights {
            may: May::All,
            private_networks: true,
        };
        pairs.give(&limited.key, all).unwrap();
        let known = pairs.known();
        block(&setup, true);
        assert!(pairs.remove(&laptop.key).is_err());
        assert!(pairs.give(&limited.key, Rights::default()).is_err());
        assert!(pairs.pair(guest("new")).is_err());
        let look = |known: &Known| {
            assert_eq!(known.rights(&laptop.key), None);
            assert_eq!(known.rights(&limited.key), Some(Rights::default()));
        };
        look(&known);
        // The next change that works does not bring anything back, and makes it last.
        block(&setup, false);
        pairs.pair(guest("other")).unwrap();
        look(&known);
        let (again, opened) = setup.open();
        assert_eq!((opened, again.list().guests.len()), (Opened::AsBefore, 2));
        look(&again.known());
    }

    /// Remembers nothing while it is locked.
    #[derive(Default)]
    struct Locks(Forgetful, std::sync::atomic::AtomicBool);

    impl Keeper for Locks {
        fn find(&self) -> io::Result<Option<Found>> {
            self.0.find()
        }
        fn make(&self, computer: &str) -> io::Result<Arc<dyn Key>> {
            self.0.make(computer)
        }
        fn remember(&self, newest: u64) -> io::Result<()> {
            if self.1.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            self.0.remember(newest)
        }
    }

    #[test]
    fn who_was_not_kept_is_not_there_after_a_new_start() {
        let folder = tempfile::tempdir().unwrap();
        let (keeper, file) = (Arc::new(Locks::default()), folder.path().join("pairs.json"));
        let locked = |yes| keeper.1.store(yes, std::sync::atomic::Ordering::SeqCst);
        let (pairs, _) = Pairs::open(keeper.clone(), &file, "this").unwrap();
        pairs.pair(guest("laptop")).unwrap();
        locked(true);
        let other = guest("other");
        assert!(pairs.pair(other.clone()).is_err());
        assert_eq!(pairs.known().rights(&other.key), None);
        locked(false);
        let (again, opened) = Pairs::open(keeper.clone(), &file, "this").unwrap();
        assert_eq!((opened, again.list().guests.len()), (Opened::AsBefore, 1));
        assert_eq!(again.known().rights(&other.key), None);
    }

    #[test]
    fn a_list_before_one_that_the_keeper_did_not_hear_of_does_not_count() {
        let folder = tempfile::tempdir().unwrap();
        let (keeper, file) = (Arc::new(Locks::default()), folder.path().join("pairs.json"));
        let locked = |yes| keeper.1.store(yes, std::sync::atomic::Ordering::SeqCst);
        let open = || Pairs::open(keeper.clone(), &file, "this");
        let (pairs, _) = open().unwrap();
        let lost = guest("lost laptop");
        pairs.pair(lost.clone()).unwrap();
        let old = std::fs::read(&file).unwrap();
        // hideCore ends before the keeper has the number.
        locked(true);
        assert!(pairs.remove(&lost.key).is_err());
        assert!(open().is_err(), "the keeper has to know first");
        locked(false);
        assert_eq!(open().unwrap().1, Opened::AsBefore);
        std::fs::write(&file, old).unwrap();
        let (again, opened) = open().unwrap();
        assert_eq!(opened, Opened::NotOurs);
        assert_eq!(again.known().rights(&lost.key), None);
    }

    #[test]
    fn a_new_key_forgets_all() {
        let setup = Setup::new();
        let (pairs, _) = setup.open();
        pairs.pair(guest("laptop")).unwrap();
        let old = pairs.key().public();
        block(&setup, true);
        assert!(pairs.renew("this").is_err());
        block(&setup, false);
        assert_ne!(pairs.key().public(), old);
        // One that was being paired knows the old key.
        assert!(pairs.let_in(old, guest("late")).is_err());
        pairs.renew("this").unwrap();
        let (again, opened) = setup.open();
        assert_eq!((opened, again.list().guests.len()), (Opened::AsBefore, 0));
    }

    #[cfg(unix)]
    #[test]
    fn the_list_is_the_users_alone() {
        use std::os::unix::fs::PermissionsExt;
        let setup = Setup::new();
        setup.open().0.pair(guest("laptop")).unwrap();
        let mode = std::fs::metadata(setup.file())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
