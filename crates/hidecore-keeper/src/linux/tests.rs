use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use hidecore_peers::pairs::{Opened, Pairs};

use super::*;

/// Encrypts by putting a mark before the bytes, and writes down its arguments.
const WORKS: &str = r#"
echo "$@" >> "$0.args"
case "$1" in
--version) echo "systemd 257 (257.1)"; echo "+PAM" ;;
encrypt) printf 'sealed:'; cat ;;
decrypt) [ "$(head -c 7)" = sealed: ] || { echo "Failed to decrypt" >&2; exit 1; }; cat ;;
esac
"#;

/// A keyring in memory: `None` means that there is none.
#[derive(Default)]
struct Fake(Mutex<FakeState>);

#[derive(Default)]
struct FakeState {
    absent: bool,
    locked: bool,
    slow: bool,
    kept: Option<Vec<u8>>,
}

impl Fake {
    fn set(&self, change: impl FnOnce(&mut FakeState)) {
        change(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

impl Ring for Fake {
    fn read(&self) -> io::Result<Reading> {
        let state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(match &*state {
            state if state.slow => return Err(io::ErrorKind::TimedOut.into()),
            state if state.absent => Reading::Absent,
            state if state.locked => Reading::Locked,
            FakeState { kept: None, .. } => Reading::Nothing,
            FakeState {
                kept: Some(kept), ..
            } => Reading::Kept(kept.clone()),
        })
    }

    fn write(&self, whole: &[u8]) -> io::Result<()> {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if state.absent || state.locked || state.slow {
            return Err(io::Error::other("The keyring takes nothing."));
        }
        state.kept = Some(whole.to_vec());
        Ok(())
    }
}

struct Setup {
    folder: tempfile::TempDir,
    ring: Arc<Fake>,
    script: Option<&'static str>,
}

impl Setup {
    /// With the given systemd-creds, or none.
    fn new(script: Option<&'static str>) -> Self {
        let setup = Self {
            folder: tempfile::tempdir().unwrap(),
            ring: Arc::default(),
            script,
        };
        setup.creds(script);
        setup
    }

    /// And no keyring either.
    fn bare() -> Self {
        let setup = Self::new(None);
        setup.ring.set(|ring| ring.absent = true);
        setup
    }

    fn creds(&self, script: Option<&str>) {
        if let Some(script) = script {
            fs::write(self.folder.path().join("fake"), script).unwrap();
        }
    }

    fn system(&self) -> System {
        // Run by the shell: a file that was just written may not start by itself.
        let fake: OsString = self.folder.path().join("fake").into();
        let program = self.script.map(|_| PathBuf::from("/bin/sh"));
        System {
            creds: Creds::of(program, vec![fake], Duration::from_secs(2)),
            ring: self.ring.clone(),
        }
    }

    fn keys(&self) -> PathBuf {
        let folder = self.folder.path().join("computers");
        files::private_folder(&folder).unwrap();
        folder
    }

    fn find(&self, file: bool) -> Result<Kept, Error> {
        self.system().find(&self.keys(), file)
    }

    fn kept(&self, file: bool) -> Kept {
        self.find(file).unwrap()
    }

    fn missing(&self, file: bool) -> Missing {
        match self.find(file) {
            Err(Error::Missing(missing)) => missing,
            other => panic!("{other:?}"),
        }
    }

    fn refused(&self, file: bool) -> String {
        match self.find(file) {
            Err(Error::Io(error)) => error.to_string(),
            other => panic!("{other:?}"),
        }
    }
}

/// Makes a key, finds it again, and remembers a number.
fn all_of_it(setup: &Setup, file: bool, place: Place) {
    let first = setup.kept(file);
    assert_eq!(first.place, place);
    assert!(first.keeper.find().unwrap().is_none());
    let key = first.keeper.make("here").unwrap();
    first.keeper.remember(7).unwrap();
    // One that comes late does not undo a newer one.
    first.keeper.remember(3).unwrap();
    let again = setup.kept(file);
    assert_eq!(again.place, place);
    let found = again.keeper.find().unwrap().unwrap();
    assert_eq!(found.key.public(), key.public());
    assert_eq!((found.computer.as_str(), found.newest), ("here", 7));
    assert!(
        key.public()
            .signed(b"what", &found.key.sign(b"what").unwrap())
    );
    let said = format!("{found:?} {again:?}");
    assert!(!said.contains("MIG"), "{said}");
    for entry in fs::read_dir(setup.keys()).unwrap() {
        let mode = entry.unwrap().metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let mode = fs::metadata(setup.keys()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
}

#[test]
fn systemd_creds_keeps_it_and_the_key_is_no_argument() {
    let setup = Setup::new(Some(WORKS));
    all_of_it(&setup, false, Place::SystemdCreds);
    let args = fs::read_to_string(setup.folder.path().join("fake.args")).unwrap();
    assert!(
        args.contains("decrypt --user --name=hidecore-computers - -"),
        "{args}"
    );
    assert!(
        !args.contains("MIG") && !args.contains("version\":"),
        "{args}"
    );
}

#[test]
fn the_keyring_keeps_it_where_systemd_is_too_old() {
    let setup = Setup::new(Some("echo 'systemd 255 (255.4)'"));
    all_of_it(&setup, false, Place::Keyring);
}

#[test]
fn a_file_keeps_it_only_if_that_is_all_right() {
    let setup = Setup::bare();
    assert_eq!(setup.missing(false), Missing::None);
    all_of_it(&setup, true, Place::File);
    assert!(setup.refused(false).contains("not allowed"));
}

#[test]
fn a_locked_keyring_is_not_an_empty_one() {
    let setup = Setup::new(None);
    setup.ring.set(|ring| ring.locked = true);
    assert_eq!(setup.missing(false), Missing::Locked);
    assert_eq!(setup.missing(true), Missing::Locked);
    setup.ring.set(|ring| ring.locked = false);
    let kept = setup.kept(false);
    kept.keeper.make("here").unwrap();
    setup.ring.set(|ring| ring.locked = true);
    assert_eq!(setup.missing(true), Missing::Locked);
    // Also one that was open when it was chosen.
    assert!(kept.keeper.find().is_err());
    assert!(kept.keeper.remember(1).is_err());
    assert!(kept.keeper.make("here").is_err());
}

#[test]
fn a_keyring_that_is_gone_or_silent_gets_no_new_key_elsewhere() {
    let setup = Setup::new(None);
    setup.kept(false).keeper.make("here").unwrap();
    setup.ring.set(|ring| ring.absent = true);
    for file in [false, true] {
        assert!(setup.refused(file).contains("none answers"));
    }
    setup.ring.set(|ring| ring.slow = true);
    assert!(setup.find(true).is_err());
}

#[test]
fn a_silent_keyring_is_no_reason_to_use_a_file() {
    let setup = Setup::bare();
    setup.ring.set(|ring| ring.slow = true);
    assert!(setup.find(true).is_err());
}

#[test]
fn the_place_that_has_a_key_stays() {
    let setup = Setup::new(None);
    let key = setup.kept(false).keeper.make("here").unwrap();
    // systemd-creds comes with an update of the system.
    let newer = Setup {
        script: Some(WORKS),
        ..setup
    };
    newer.creds(Some(WORKS));
    let kept = newer.kept(false);
    assert_eq!(kept.place, Place::Keyring);
    assert_eq!(
        kept.keeper.find().unwrap().unwrap().key.public(),
        key.public()
    );
    // Also when its note is lost.
    fs::remove_file(newer.keys().join(NOTE)).unwrap();
    assert_eq!(newer.kept(false).place, Place::Keyring);
    // Taken out of the keyring, it is nowhere: the best place is chosen.
    fs::write(newer.keys().join(NOTE), "keyring").unwrap();
    newer.ring.set(|ring| ring.kept = None);
    assert_eq!(newer.kept(false).place, Place::SystemdCreds);
}

#[test]
fn a_key_that_systemd_creds_sealed_is_never_replaced() {
    let setup = Setup::new(Some(WORKS));
    setup.kept(false).keeper.make("here").unwrap();
    let without = Setup {
        script: None,
        ..setup
    };
    for file in [false, true] {
        assert!(without.refused(file).contains("cannot be used"));
    }
}

#[test]
fn a_service_that_fails_is_an_error_and_no_file() {
    const FAILS: &str = r#"
case "$1" in
--version) echo "systemd 257" ;;
*) echo "Failed to connect to the service" >&2; echo "the-secret"; exit 1 ;;
esac
"#;
    let setup = Setup::new(Some(FAILS));
    setup.ring.set(|ring| ring.absent = true);
    let kept = setup.kept(true);
    assert_eq!(kept.place, Place::SystemdCreds);
    let error = kept.keeper.make("here").unwrap_err().to_string();
    assert_eq!(
        error,
        "systemd-creds failed: Failed to connect to the service"
    );
    assert!(!setup.keys().join(FILE).exists());
    // And what was sealed before is an error, not no key.
    fs::write(setup.keys().join(CREDENTIAL), "sealed:00").unwrap();
    assert!(setup.kept(true).keeper.find().is_err());
}

#[test]
fn what_does_not_answer_or_answers_nonsense_is_an_error() {
    for (script, part) in [
        ("sleep 30", "did not answer"),
        // Its child keeps the pipes open after it is killed.
        ("sleep 30 & wait", "did not answer"),
        ("exec >&-; sleep 30", "did not answer"),
        ("echo nonsense", "version"),
        ("head -c 10000000 /dev/zero", "too much"),
        ("exit 3", "failed"),
    ] {
        let setup = Setup::new(Some(script));
        let begin = Instant::now();
        let error = setup.refused(true);
        assert!(error.contains(part), "{script}: {error}");
        assert!(begin.elapsed() < Duration::from_secs(4), "{script}");
    }
}

#[test]
fn garbage_where_the_key_was_is_an_error() {
    let setup = Setup::new(Some(WORKS));
    setup.kept(false).keeper.make("here").unwrap();
    for garbage in ["rubbish", "sealed:rubbish!", "sealed:{}"] {
        fs::write(setup.keys().join(CREDENTIAL), garbage).unwrap();
        let kept = setup.kept(false);
        assert!(kept.keeper.find().is_err(), "{garbage}");
        assert!(kept.keeper.remember(9).is_err(), "{garbage}");
    }
    let setup = Setup::bare();
    fs::write(
        setup.keys().join(FILE),
        "{\"version\":1,\"key\":\"MIGsecret\"",
    )
    .unwrap();
    let error = setup.kept(true).keeper.find().unwrap_err().to_string();
    assert!(!error.contains("MIG"), "{error}");
    fs::write(
        setup.keys().join(FILE),
        r#"{"version":2,"key":"","computer":"","newest":0}"#,
    )
    .unwrap();
    assert!(setup.kept(true).keeper.find().is_err());
}

#[test]
fn a_note_that_says_nothing_is_an_error() {
    let setup = Setup::new(Some(WORKS));
    fs::write(setup.keys().join(NOTE), "elsewhere").unwrap();
    assert!(setup.refused(true).contains("note"));
}

/// A file that was put there counts for nothing where there is something better.
#[test]
fn a_file_without_its_note_is_not_taken_over_a_better_place() {
    let setup = Setup::new(Some(WORKS));
    fs::write(setup.keys().join(FILE), "planted").unwrap();
    assert_eq!(setup.kept(true).place, Place::SystemdCreds);
}

#[test]
fn pairs_stay_with_it() {
    let setup = Setup::new(Some(WORKS));
    let file = setup.folder.path().join("pairs.json");
    let open = || Pairs::open(setup.kept(false).keeper, &file, "here").unwrap();
    let (pairs, opened) = open();
    assert_eq!(opened, Opened::New);
    let key = pairs.key().public();
    pairs.remove(&key).unwrap();
    let (again, opened) = open();
    assert_eq!((opened, again.key().public()), (Opened::AsBefore, key));
}

#[test]
fn which_computer_is_said_without_its_id() {
    let id = "0123456789abcdef0123456789abcdef";
    let one = hashed(&format!("{id}\n")).unwrap();
    assert_eq!(one, hashed(id).unwrap());
    assert_eq!(one.len(), 64);
    assert!(!one.contains(id));
    assert_ne!(one, hashed("1123456789abcdef0123456789abcdef").unwrap());
    for none in ["", "uninitialized", "0123"] {
        assert!(hashed(none).is_err(), "{none}");
    }
}
