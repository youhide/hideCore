//! macOS: the login keychain, for this program alone, as ADR 0027 has it for HTTPS.

use std::io;
use std::path::Path;
use std::sync::Arc;

use hidecore_platform::macos::keychain;

use crate::record::{Bytes, Recorded};
use crate::{Error, Kept, Place, within};

const SERVICE: &str = "hideCore";
const ACCOUNT: &str = "computers";
const LABEL: &str = "hideCore: the key of this computer";

struct Keychain;

impl Bytes for Keychain {
    fn read(&self) -> io::Result<Option<Vec<u8>>> {
        within(|| keychain::read(SERVICE, ACCOUNT))
    }

    fn write(&self, whole: &[u8]) -> io::Result<()> {
        let whole = whole.to_vec();
        within(move || keychain::write(SERVICE, ACCOUNT, LABEL, &whole))
    }
}

pub(crate) fn find(_folder: &Path, _file_is_all_right: bool) -> Result<Kept, Error> {
    Ok(Kept {
        place: Place::Keychain,
        keeper: Arc::new(Recorded::new(Keychain)),
    })
}

pub(crate) fn this_computer() -> io::Result<String> {
    within(keychain::computer_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes an item of its own name, which stays: take it out in Keychain Access.
    #[test]
    #[ignore = "writes into the login keychain of whoever runs it"]
    fn the_login_keychain() {
        let (service, account) = ("hideCore test", "computers");
        let label = "hideCore: a test";
        for text in [&b"first"[..], b"second"] {
            keychain::write(service, account, label, text).unwrap();
            let read = keychain::read(service, account).unwrap();
            assert_eq!(read.as_deref(), Some(text));
        }
        assert_eq!(keychain::read(service, "nobody").unwrap(), None);
        assert!(!this_computer().unwrap().is_empty());
    }
}
