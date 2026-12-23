//! A file that has another name until it is whole: what is cut short leaves nothing of it,
//! and the one that was there before stays.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use hidecore_platform::files;

/// Dropped before it is finished, it is gone.
pub struct Unfinished {
    file: File,
    at: Option<PathBuf>,
    to: PathBuf,
}

impl Unfinished {
    /// One that whoever may look in its folder reads. An error too if it could not have its
    /// name in the end.
    pub fn create(to: &Path) -> io::Result<Self> {
        Self::with(to, |at| File::create_new(at))
    }

    /// One that only the user reads.
    pub fn private(to: &Path) -> io::Result<Self> {
        Self::with(to, files::new_private_file)
    }

    fn with(to: &Path, create: impl Fn(&Path) -> io::Result<File>) -> io::Result<Self> {
        let name = to.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        if to.is_dir() {
            return Err(io::Error::other(format!("{} is a folder", to.display())));
        }
        files::can_replace(to)?;
        let mut number = 1;
        loop {
            let mut other = name.to_owned();
            other.push(".unfinished");
            if number > 1 {
                other.push(format!("-{number}"));
            }
            let at = to.with_file_name(other);
            match create(&at) {
                Ok(file) => {
                    return Ok(Self {
                        file,
                        at: Some(at),
                        to: to.to_owned(),
                    });
                }
                // Of an app that was killed, or another copy that goes on.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists && number < 100 => {
                    number += 1;
                }
                Err(error) => {
                    return Err(io::Error::other(format!("{}: {error}", at.display())));
                }
            }
        }
    }

    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let written = self.file.write_all(bytes);
        written.map_err(|error| io::Error::other(format!("{}: {error}", self.to.display())))
    }

    /// Gives it its name.
    pub fn finish(&mut self) -> io::Result<()> {
        self.file.sync_all()?;
        if let Some(at) = &self.at {
            files::replace(at, &self.to)?;
            self.at = None;
        }
        Ok(())
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        if let Some(at) = &self.at {
            let _ = fs::remove_file(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_has_its_name_once_it_is_whole() {
        let folder = tempfile::tempdir().unwrap();
        let to = folder.path().join("data.tar");
        let there = || {
            let mut names: Vec<_> = fs::read_dir(folder.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };
        fs::write(&to, "the one before").unwrap();
        let mut one = Unfinished::create(&to).unwrap();
        one.write(b"half").unwrap();
        let other = Unfinished::create(&to).unwrap();
        assert_eq!(
            there(),
            ["data.tar", "data.tar.unfinished", "data.tar.unfinished-2"]
        );
        drop(other);
        assert_eq!(fs::read(&to).unwrap(), b"the one before");
        one.finish().unwrap();
        drop(one);
        assert_eq!(there(), ["data.tar"]);
        assert_eq!(fs::read(&to).unwrap(), b"half");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            Unfinished::private(&to).unwrap().finish().unwrap();
            assert_eq!(
                fs::metadata(&to).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        assert!(Unfinished::create(folder.path()).is_err());
        assert!(Unfinished::create(&folder.path().join("no/such.tar")).is_err());
        assert_eq!(there(), ["data.tar"]);
    }
}
