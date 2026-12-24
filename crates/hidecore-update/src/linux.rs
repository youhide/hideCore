//! hideCore on Linux (ADR 0029). An AppImage is one file, which this replaces: the
//! new one copies itself to the user's folder when it opens. What a package
//! installed is the system's, and its user only hears of a new version.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use hidecore_appimage::copy;
use hidecore_appimage::image::Image;
use hidecore_client::control::Client;
use hidecore_core::paths::Paths;
use semver::Version;

use crate::{Platform, Updater, exchange, package, release};

/// Where a package puts hideCore.
const PACKAGED: &str = "/usr/lib/hidecore";

/// How long a new hideCore has to say that it cannot open.
const OPENS: Duration = Duration::from_secs(3);

pub(crate) fn updater() -> Option<Updater> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let folder = exe.parent()?.parent()?;
    let paths = Paths::current()?;
    let (platform, app): (Box<dyn Platform>, _) = if folder == Path::new(PACKAGED) {
        (Box::new(Packaged), folder.to_path_buf())
    } else {
        // A folder that somebody built has no image, and nothing to update.
        let image = copy::image_of(folder)?;
        (Box::new(AppImage::of(folder)), image)
    };
    Some(Updater::new(
        platform,
        app,
        Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate's version is one"),
        release::LATEST.to_owned(),
        paths.data_dir.join("update"),
    ))
}

/// Installed by `apt` or `dnf`.
struct Packaged;

impl Platform for Packaged {
    fn package(&self) -> &str {
        // No file's name ends so: the release's page is where to get it.
        "/"
    }

    fn obstacle(&self, _: &Path) -> Option<String> {
        Some("it was installed as a package, and the new one is installed the same way".into())
    }

    fn unpack(&self, _: &Path, _: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn check(&self, _: &Path, _: &Path, _: &Version) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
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

/// The app is the file. What runs is its copy in `folder`.
pub struct AppImage {
    folder: PathBuf,
    /// The checksum of what was downloaded, which was the published one.
    downloaded: Mutex<Option<String>>,
}

impl AppImage {
    pub fn of(folder: &Path) -> Self {
        Self {
            folder: folder.to_path_buf(),
            downloaded: Mutex::new(None),
        }
    }

    fn hidecore(&self, what: &str) -> io::Result<()> {
        let output = Command::new(self.folder.join("bin/hidecore"))
            .arg(what)
            .stdin(Stdio::null())
            .output()?;
        if output.status.success() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&output.stderr);
        Err(io::Error::other(
            text.trim().trim_start_matches("hidecore: ").to_owned(),
        ))
    }
}

/// Whether files in `folder` can be exchanged, which not every disk can, nor every
/// user in every folder.
fn try_exchange(folder: &Path) -> io::Result<()> {
    let probe = |which| folder.join(format!(".hidecore-{}-{which}", std::process::id()));
    let (one, other) = (probe(1), probe(2));
    let tried = fs::write(&one, "1")
        .and_then(|()| fs::write(&other, "2"))
        .and_then(|()| exchange(&one, &other));
    let _ = fs::remove_file(one);
    let _ = fs::remove_file(other);
    tried
}

impl Platform for AppImage {
    fn package(&self) -> &str {
        if cfg!(target_arch = "aarch64") {
            "-aarch64.AppImage"
        } else {
            "-x86_64.AppImage"
        }
    }

    fn obstacle(&self, app: &Path) -> Option<String> {
        if !app.is_file() {
            return Some(format!(
                "its AppImage is not at {} any more: open it where it is now",
                app.display()
            ));
        }
        let folder = app.parent()?;
        match try_exchange(folder) {
            Ok(()) => None,
            Err(error) if error.kind() == io::ErrorKind::Other => Some(error.to_string()),
            Err(_) => Some(format!("you cannot change what is in {}", folder.display())),
        }
    }

    fn unpack(&self, package: &Path, new: &Path) -> io::Result<()> {
        *self.downloaded.lock().expect("never poisoned") = Some(package::checksum(package)?);
        // Perhaps from one disk to another.
        fs::copy(package, new)?;
        fs::set_permissions(new, fs::Permissions::from_mode(0o755))
    }

    fn check(&self, _: &Path, new: &Path, version: &Version) -> io::Result<()> {
        let downloaded = self.downloaded.lock().expect("never poisoned").clone();
        if downloaded != Some(package::checksum(new)?) {
            return Err(io::Error::other("it is not what was downloaded any more"));
        }
        let found = Image::open(new)?.version()?;
        if found != version.to_string() {
            return Err(io::Error::other(format!(
                "it says it is {found}, and not {version}"
            )));
        }
        Ok(())
    }

    fn settings(&self) -> io::Result<()> {
        crate::read_settings()
    }

    fn stop(&self, _: &Path) -> io::Result<()> {
        // The copy's: it ends the service and waits for the daemon to be gone.
        self.hidecore("stop")?;
        let paths = Paths::current().ok_or_else(|| io::Error::other("no home folder"))?;
        if Client::connect(&paths.control_socket)?.is_some() {
            return Err(io::Error::other(
                "a hidecored that was started by hand still runs: stop it first",
            ));
        }
        Ok(())
    }

    fn start(&self, _: &Path) -> io::Result<()> {
        self.hidecore("start")
    }

    fn open(&self, app: &Path) -> io::Result<()> {
        // It outlives this one, and a terminal that this one was opened from.
        let mut opened = Command::new(app)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        let until = Instant::now() + OPENS;
        while Instant::now() < until {
            if let Some(status) = opened.try_wait()?
                && !status.success()
            {
                return Err(io::Error::other(format!("it ended, {status}")));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use hidecore_appimage::image::testing::appimage;

    use super::*;

    #[test]
    fn an_image_is_checked_until_it_is_put_in_place() {
        let folder = tempfile::tempdir().unwrap();
        let old = appimage(folder.path(), "old", "1.0.0");
        let package = appimage(folder.path(), "package", "2.0.0");
        let new = folder.path().join(".old.AppImage.update");
        let platform = AppImage::of(folder.path());
        let two = Version::new(2, 0, 0);
        // Nothing was downloaded yet.
        fs::copy(&package, &new).unwrap();
        assert!(platform.check(&old, &new, &two).is_err());

        platform.unpack(&package, &new).unwrap();
        platform.check(&old, &new, &two).unwrap();
        let mode = new.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        let other = platform.check(&old, &new, &Version::new(3, 0, 0));
        assert_eq!(
            other.unwrap_err().to_string(),
            "it says it is 2.0.0, and not 3.0.0"
        );

        // Somebody writes to it while it waits.
        let mut bytes = fs::read(&new).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&new, bytes).unwrap();
        assert!(platform.check(&old, &new, &two).is_err());
    }

    #[test]
    fn where_an_image_cannot_be_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let platform = AppImage::of(folder.path());
        let gone = platform
            .obstacle(&folder.path().join("a.AppImage"))
            .unwrap();
        assert!(gone.contains("not at"), "{gone}");
        let image = appimage(folder.path(), "a", "1.0.0");
        assert_eq!(platform.obstacle(&image), None);
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
        // `/proc` takes no file from anybody.
        assert!(platform.obstacle(Path::new("/proc/version")).is_some());
        assert!(Packaged.obstacle(Path::new(PACKAGED)).is_some());
    }
}
