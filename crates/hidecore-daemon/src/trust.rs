//! The certificates that were added to this computer, for the engine to trust too
//! (ADR 0032). Only read, and only those that the computer's user or whoever manages it
//! added: never the rest of its list.

use std::io;
use std::sync::Arc;

use base64::prelude::{BASE64_STANDARD, Engine as _};
use x509_parser::prelude::{FromDer, X509Certificate, X509Name};

/// Finds them, as [`added`] does. It may take its time.
pub type Look = Arc<dyn Fn() -> io::Result<Vec<Added>> + Send + Sync>;

/// More than anybody adds. What is beyond them is left out, and said in the log.
const MOST: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Added {
    /// Whose it is, for people.
    pub name: String,
    der: Vec<u8>,
}

impl Added {
    /// `None` for one that cannot be read or is not valid now.
    fn new(der: Vec<u8>) -> Option<Self> {
        let (rest, certificate) = X509Certificate::from_der(&der).ok()?;
        if !rest.is_empty() || !certificate.validity().is_valid() {
            return None;
        }
        let name = name(certificate.subject());
        Some(Self { name, der })
    }

    pub fn pem(&self) -> String {
        let text = BASE64_STANDARD.encode(&self.der);
        let mut pem = String::from("-----BEGIN CERTIFICATE-----\n");
        for line in text.as_bytes().chunks(64) {
            pem.push_str(std::str::from_utf8(line).expect("base64 is ASCII"));
            pem.push('\n');
        }
        pem.push_str("-----END CERTIFICATE-----\n");
        pem
    }
}

/// What people know a certificate by.
fn name(subject: &X509Name) -> String {
    let text = subject
        .iter_common_name()
        .chain(subject.iter_organizational_unit())
        .chain(subject.iter_organization())
        .find_map(|part| part.as_str().ok())
        .map_or_else(|| subject.to_string(), str::to_owned);
    // It goes to terminals and the log.
    let text: String = text.chars().filter(|c| !c.is_control()).take(100).collect();
    if text.trim().is_empty() {
        "without a name".into()
    } else {
        text
    }
}

/// Those of this computer that are good now, each once and in order.
pub fn added() -> io::Result<Vec<Added>> {
    Ok(sorted(of_this_computer()?))
}

fn sorted(found: Vec<Vec<u8>>) -> Vec<Added> {
    let mut added: Vec<Added> = found.into_iter().filter_map(Added::new).collect();
    added.sort();
    added.dedup();
    if added.len() > MOST {
        log!("{} certificates were added here: {MOST} count", added.len());
        added.truncate(MOST);
    }
    added
}

#[cfg(target_os = "macos")]
use hidecore_platform::macos::trusted as of_this_computer;

#[cfg(target_os = "linux")]
fn of_this_computer() -> io::Result<Vec<Vec<u8>>> {
    linux::in_both(&linux::FOLDERS, &linux::LISTS)
}

/// There is no engine to give them to yet.
#[cfg(windows)]
fn of_this_computer() -> io::Result<Vec<Vec<u8>>> {
    Ok(Vec::new())
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashSet;
    use std::fs::{self, File};
    use std::io::{self, Read};
    use std::path::Path;

    use rustls::pki_types::CertificateDer;
    use rustls::pki_types::pem::PemObject;

    /// Where each system has what was added to it.
    pub const FOLDERS: [&str; 4] = [
        // Debian, Ubuntu, Alpine
        "/usr/local/share/ca-certificates",
        // Fedora and its relatives
        "/etc/pki/ca-trust/source/anchors",
        // Arch
        "/etc/ca-certificates/trust-source/anchors",
        // openSUSE
        "/etc/pki/trust/anchors",
    ];

    /// What each system makes of it and of its own, for its programs.
    pub const LISTS: [&str; 3] = [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
        "/etc/ssl/ca-bundle.pem",
    ];

    /// A certificate has a few KB, and a system's list some hundred of them.
    const LONGEST: u64 = 8 << 20;
    /// Folders in folders, which Debian looks into.
    const DEEPEST: usize = 4;
    const MOST_FILES: usize = 2000;

    /// The certificates in the folders that are in one of the lists too: what is only in a
    /// folder is not trusted yet, or no more.
    pub fn in_both(
        folders: &[impl AsRef<Path>],
        lists: &[impl AsRef<Path>],
    ) -> io::Result<Vec<Vec<u8>>> {
        let mut added = Vec::new();
        let mut left = MOST_FILES;
        for folder in folders {
            read_folder(folder.as_ref(), DEEPEST, &mut left, &mut added);
        }
        if added.is_empty() {
            return Ok(added);
        }
        let mut trusted = HashSet::new();
        for list in lists {
            match read(list.as_ref()) {
                Ok(certificates) => trusted.extend(certificates),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        added.retain(|der| trusted.contains(der));
        Ok(added)
    }

    /// One that cannot be read is as if it was not there: the others still count.
    fn read_folder(folder: &Path, deep: usize, left: &mut usize, into: &mut Vec<Vec<u8>>) {
        let Ok(entries) = fs::read_dir(folder) else {
            return;
        };
        for entry in entries.flatten() {
            if *left == 0 {
                return;
            }
            *left -= 1;
            let path = entry.path();
            // What a link leads to counts, as for the system's own tools.
            let Ok(kind) = fs::metadata(&path) else {
                continue;
            };
            if kind.is_dir() && deep > 0 {
                read_folder(&path, deep - 1, left, into);
            } else if kind.is_file()
                && let Ok(certificates) = read(&path)
            {
                into.extend(certificates);
            }
        }
    }

    /// The certificates in a file: any number as PEM, or one as it is.
    fn read(path: &Path) -> io::Result<Vec<Vec<u8>>> {
        let mut bytes = Vec::new();
        File::open(path)?.take(LONGEST).read_to_end(&mut bytes)?;
        let pem: Vec<_> = CertificateDer::pem_slice_iter(&bytes)
            .filter_map(|certificate| Some(certificate.ok()?.to_vec()))
            .collect();
        Ok(if pem.is_empty() { vec![bytes] } else { pem })
    }

    #[cfg(test)]
    mod tests {
        use super::super::sorted;
        use super::super::tests::certificate;
        use super::*;

        #[test]
        fn what_was_added_and_is_in_the_list() {
            let folder = tempfile::tempdir().unwrap();
            let at = |name: &str| folder.path().join(name);
            fs::create_dir_all(at("added/office")).unwrap();
            let [mine, der, inner, new, theirs] =
                ["Mine", "As it is", "Deeper", "Not yet", "The system's"].map(certificate);
            fs::write(at("added/two.crt"), mine.pem() + &new.pem()).unwrap();
            fs::write(at("added/one.der"), &der.der).unwrap();
            fs::write(at("added/office/one.crt"), inner.pem()).unwrap();
            fs::write(at("added/README"), "Put them here.").unwrap();
            std::os::unix::fs::symlink(at("nowhere"), at("added/broken")).unwrap();
            let list = [&theirs, &inner, &der, &mine].map(|added| format!("# x\n{}", added.pem()));
            fs::write(at("list.pem"), list.concat()).unwrap();

            let find =
                |folder, list| sorted(in_both(&[at(folder)], &[at("no"), at(list)]).unwrap());
            let names: Vec<_> = find("added", "list.pem")
                .into_iter()
                .map(|added| added.name)
                .collect();
            assert_eq!(names, ["As it is", "Deeper", "Mine"]);
            assert_eq!(find("nowhere", "list.pem"), []);
            assert_eq!(find("added", "nowhere"), []);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use rcgen::{CertificateParams, DnType, KeyPair, date_time_ymd};

    fn signed(change: impl FnOnce(&mut CertificateParams)) -> Vec<u8> {
        let mut params = CertificateParams::default();
        change(&mut params);
        let key = KeyPair::generate().unwrap();
        params.self_signed(&key).unwrap().der().to_vec()
    }

    pub fn certificate(name: &str) -> Added {
        Added::new(signed(|params| {
            params.distinguished_name.push(DnType::CommonName, name);
        }))
        .unwrap()
    }

    #[test]
    fn only_good_ones_and_each_once() {
        let (b, a) = (certificate("B"), certificate("A"));
        let past = signed(|params| {
            params.not_before = date_time_ymd(2001, 1, 1);
            params.not_after = date_time_ymd(2002, 1, 1);
        });
        let future = signed(|params| params.not_before = date_time_ymd(3001, 1, 1));
        let mut longer = a.der.clone();
        longer.push(0);
        let found = vec![
            b.der.clone(),
            past,
            future,
            b"no certificate".to_vec(),
            Vec::new(),
            longer,
            a.der.clone(),
            b.der.clone(),
        ];
        assert_eq!(sorted(found), [a, b]);
    }

    #[test]
    fn names_for_people() {
        let named = |kind: DnType, name: &str| {
            let der = signed(|params| {
                params.distinguished_name = rcgen::DistinguishedName::new();
                params.distinguished_name.push(kind, name);
            });
            Added::new(der).unwrap().name
        };
        assert_eq!(named(DnType::CommonName, "Shop CA"), "Shop CA");
        assert_eq!(named(DnType::OrganizationName, "Shop"), "Shop");
        assert_eq!(named(DnType::CommonName, "a\u{1b}[2Jb\n"), "a[2Jb");
        assert_eq!(named(DnType::CommonName, " "), "without a name");
        assert_eq!(named(DnType::CountryName, "BR"), "C=BR");
    }

    #[test]
    fn as_pem() {
        use rustls::pki_types::CertificateDer;
        use rustls::pki_types::pem::PemObject;

        let added = certificate("A");
        let pem = added.pem();
        assert!(pem.lines().all(|line| line.len() <= 64), "{pem}");
        let back = CertificateDer::from_pem_slice(pem.as_bytes()).unwrap();
        assert_eq!(back.as_ref(), added.der);
    }
}
