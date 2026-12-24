//! What is known of an update that did not end well. The app is closed for an update, so
//! what comes back to the user is another process, and has to read why.
//!
//! The file is there from before anything stops until the new version is in place: a line
//! with the version that was there, one with the version that was wanted, and then the
//! reason, once somebody has one. Windows' installer adds it (`assets/windows/hidecore.iss`),
//! and takes the file away when it is done.

use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use semver::Version;

/// An update after which the old version is still there, or a part of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unfinished {
    pub from: Version,
    pub wanted: Version,
    /// `None` when it was cut short: a computer that went off, or a program ended by force.
    pub reason: Option<String>,
}

impl fmt::Display for Unfinished {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let wanted = &self.wanted;
        match &self.reason {
            Some(reason) => {
                let reason = reason.trim_end_matches('.');
                write!(f, "hideCore {wanted} could not be installed: {reason}.")
            }
            None => write!(f, "The update to hideCore {wanted} did not finish."),
        }
    }
}

impl Unfinished {
    pub(crate) fn write(&self, file: &Path) -> io::Result<()> {
        if let Some(folder) = file.parent() {
            fs::create_dir_all(folder)?;
        }
        let reason = self.reason.as_deref().unwrap_or_default();
        let mut open = fs::File::create(file)?;
        write!(open, "{}\n{}\n{reason}", self.from, self.wanted)?;
        // It is for a computer that goes off, too.
        open.sync_all()
    }

    /// `None` without one, or when nobody can make sense of it.
    pub(crate) fn read(file: &Path) -> Option<Self> {
        let text = String::from_utf8_lossy(&fs::read(file).ok()?).into_owned();
        let mut lines = text.lines().map(str::trim);
        let from = Version::parse(lines.next()?).ok()?;
        let wanted = Version::parse(lines.next()?).ok()?;
        let reason: Vec<_> = lines.filter(|line| !line.is_empty()).collect();
        Some(Self {
            from,
            wanted,
            reason: (!reason.is_empty()).then(|| reason.join(" ")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_read_as_it_was_written() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("data/unfinished");
        assert_eq!(Unfinished::read(&file), None);
        let mut update = Unfinished {
            from: Version::new(0, 6, 0),
            wanted: Version::new(0, 6, 1),
            reason: None,
        };
        update.write(&file).unwrap();
        assert_eq!(Unfinished::read(&file), Some(update.clone()));
        assert_eq!(
            update.to_string(),
            "The update to hideCore 0.6.1 did not finish."
        );

        // As the installer adds to it.
        let mut open = fs::OpenOptions::new().append(true).open(&file).unwrap();
        open.write_all("it did not stop: S\u{e3}o Paulo.\r\n".as_bytes())
            .unwrap();
        update.reason = Some("it did not stop: S\u{e3}o Paulo.".into());
        assert_eq!(Unfinished::read(&file), Some(update.clone()));
        assert_eq!(
            update.to_string(),
            "hideCore 0.6.1 could not be installed: it did not stop: S\u{e3}o Paulo."
        );
    }

    #[test]
    fn what_makes_no_sense_says_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("unfinished");
        for text in ["", "0.6.0", "0.6.0\n", "0.6.0\nx\nwhy", "\0\0\0\0\0\0"] {
            fs::write(&file, text).unwrap();
            assert_eq!(Unfinished::read(&file), None, "{text:?}");
        }
    }
}
