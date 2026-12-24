//! hideCore on Windows (ADR 0033), where the installer is what replaces the app: it stops
//! the engine and this app, puts the new files in the place of the old ones, and opens the
//! new app. Here it is downloaded, checked and started.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use hidecore_core::paths::Paths;
use hidecore_platform::windows::{start_apart, version_of};
use semver::Version;

use crate::{Failure, Platform, Updater, package, release};

/// What the installer leaves beside the app, for Windows to remove it with.
const INSTALLED: &str = "unins000.exe";

/// How long the installer that opened this app may take to be gone.
const GOES: Duration = Duration::from_secs(20);

pub(crate) fn updater() -> Option<Updater> {
    let exe = std::env::current_exe().ok()?;
    let app = exe.parent()?.parent()?;
    // One that somebody built or unpacked has no installer to replace it.
    if !app.join(INSTALLED).is_file() {
        return None;
    }
    let paths = Paths::current()?;
    Some(Updater::new(
        Box::new(Installer::new(paths.data_dir.join("logs/update.log"))),
        app.to_owned(),
        Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate's version is one"),
        release::LATEST.to_owned(),
        paths.data_dir.join("update"),
    ))
}

/// What waits is the installer, one file.
pub struct Installer {
    /// Where it writes down what it does.
    log: PathBuf,
    /// The checksum of what was downloaded, which was the published one.
    downloaded: Mutex<Option<String>>,
}

impl Installer {
    pub fn new(log: PathBuf) -> Self {
        Self {
            log,
            downloaded: Mutex::new(None),
        }
    }
}

impl Platform for Installer {
    fn package(&self) -> &str {
        "-windows-x86_64-setup.exe"
    }

    /// It is in the user's own folder.
    fn obstacle(&self, _: &Path) -> Option<String> {
        None
    }

    /// Under the name of a program, which Windows starts and its scanners know.
    fn waiting(&self, app: &Path) -> PathBuf {
        app.with_file_name("hideCore-update.exe")
    }

    fn unpack(&self, package: &Path, new: &Path) -> io::Result<()> {
        *self.downloaded.lock().expect("never poisoned") = Some(package::checksum(package)?);
        // Perhaps from one disk to another.
        fs::copy(package, new).map(drop)
    }

    fn check(&self, _: &Path, new: &Path, version: &Version) -> io::Result<()> {
        let downloaded = self.downloaded.lock().expect("never poisoned").clone();
        if downloaded != Some(package::checksum(new)?) {
            return Err(io::Error::other("it is not what was downloaded any more"));
        }
        let [major, minor, patch, _] = version_of(new)?;
        let found = Version::new(major.into(), minor.into(), patch.into());
        // Windows has no place for more than numbers.
        if (found.major, found.minor, found.patch) != (version.major, version.minor, version.patch)
        {
            return Err(io::Error::other(format!(
                "it says it is {found}, and not {version}"
            )));
        }
        Ok(())
    }

    /// Has the installer do all of it. It ends this app on its way, so what comes back is
    /// nearly always why it could not.
    fn replace(&self, app: &Path, new: &Path) -> Result<(), Failure> {
        let run = || {
            if let Some(folder) = self.log.parent() {
                fs::create_dir_all(folder)?;
            }
            let mut log = std::ffi::OsString::from("/LOG=");
            log.push(&self.log);
            start_apart(
                new,
                &[
                    OsStr::new("/VERYSILENT"),
                    OsStr::new("/SUPPRESSMSGBOXES"),
                    OsStr::new("/NORESTART"),
                    // It may write down for this app why it failed.
                    OsStr::new("/FromApp=1"),
                    &log,
                ],
                // Nobody can replace a folder that somebody is in.
                app.parent().unwrap_or(app),
                None,
            )?
            .wait()
        };
        match run() {
            Ok(0) => Ok(()),
            Ok(code) => Err(Failure::Kept(io::Error::other(format!(
                "the installer ended with {code}"
            )))),
            Err(error) => Err(Failure::Kept(error)),
        }
    }

    /// The installer puts one file in place after the other.
    fn tells_its_end(&self) -> bool {
        true
    }

    fn log(&self) -> Option<PathBuf> {
        Some(self.log.clone())
    }

    /// The installer opens the new app before it ends, and Windows keeps its file until then.
    fn remove(&self, waiting: &Path) {
        let deadline = Instant::now() + GOES;
        while let Err(error) = fs::remove_file(waiting) {
            if error.kind() == io::ErrorKind::NotFound || Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn settings(&self) -> io::Result<()> {
        crate::read_settings()
    }

    fn stop(&self, _: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn start(&self, _: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn open(&self, _: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program of Windows' own, in the place of an installer.
    fn program(name: &str) -> PathBuf {
        let windows = std::env::var_os("SystemRoot").unwrap();
        Path::new(&windows).join("System32").join(name)
    }

    #[test]
    fn an_installer_is_checked_until_it_is_started() {
        let folder = tempfile::tempdir().unwrap();
        let app = folder.path().join("hideCore");
        let package = program("where.exe");
        let installer = Installer::new(folder.path().join("logs/update.log"));
        let new = installer.waiting(&app);
        assert_eq!(new.parent(), Some(folder.path()));
        // Nothing was downloaded yet.
        fs::copy(&package, &new).unwrap();
        // Of the copy: Windows gives an older one for what is in its own folder.
        let [major, minor, patch, _] = version_of(&new).unwrap();
        let version = Version::new(major.into(), minor.into(), patch.into());
        assert!(installer.check(&app, &new, &version).is_err());

        installer.unpack(&package, &new).unwrap();
        installer.check(&app, &new, &version).unwrap();
        package::flush(&new).unwrap();
        let other = installer.check(&app, &new, &Version::new(1, 2, 3));
        assert!(other.unwrap_err().to_string().ends_with("and not 1.2.3"));

        // Somebody writes to it while it waits.
        let mut bytes = fs::read(&new).unwrap();
        bytes.push(1);
        fs::write(&new, bytes).unwrap();
        assert!(installer.check(&app, &new, &version).is_err());
        installer.remove(&new);
        assert!(!new.exists());
        installer.remove(&new);
    }

    #[test]
    fn an_installer_that_fails_says_so() {
        let folder = tempfile::tempdir().unwrap();
        let installer = Installer::new(folder.path().join("logs/update.log"));
        let app = folder.path().join("hideCore");
        // It knows none of what it is told.
        let failed = installer.replace(&app, &program("where.exe"));
        let Err(Failure::Kept(error)) = failed else {
            panic!("{failed:?}");
        };
        assert!(error.to_string().contains("ended with"), "{error}");
        let gone = installer.replace(&app, &folder.path().join("gone.exe"));
        assert!(matches!(gone, Err(Failure::Kept(_))));
    }

    #[test]
    fn what_was_only_built_is_not_updated() {
        assert!(updater().is_none());
    }
}
