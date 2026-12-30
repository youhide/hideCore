//! Updates (ADR 0022): finds a newer release on GitHub, gets it ready beside
//! the running app without stopping anything, and then puts it in its place in
//! one step. The app says when, and shows how it goes; every call here blocks.

#[cfg(unix)]
pub mod image;
pub mod kubectl;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod package;
mod release;
#[cfg(any(target_os = "macos", all(test, unix)))]
mod reopen;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod unfinished;
#[cfg(windows)]
pub mod windows;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use hidecore_core::paths::Paths;

pub use release::{Package, RELEASES_PAGE, Release};
pub use semver::Version;
pub use unfinished::Unfinished;

/// What differs from system to system.
pub trait Platform: Send + Sync {
    /// How the name of this system's file in a release ends.
    fn package(&self) -> &str;
    /// Why the app cannot be replaced where it is. `None` when it can.
    fn obstacle(&self, app: &Path) -> Option<String>;
    /// Takes the app out of the downloaded `package`, and makes it `new`.
    fn unpack(&self, package: &Path, new: &Path) -> io::Result<()>;
    /// Whether `new` is this version, whole, and from who made `app`.
    fn check(&self, app: &Path, new: &Path, version: &Version) -> io::Result<()>;
    /// Whether the engine could start again with the user's settings. The new version takes
    /// what this one does.
    fn settings(&self) -> io::Result<()>;
    /// Stops the engine and all that runs of `app` but its window, for good.
    fn stop(&self, app: &Path) -> io::Result<()>;
    /// Starts the engine again.
    fn start(&self, app: &Path) -> io::Result<()>;
    /// Opens the app, which starts its engine. It may wait for this one to be gone.
    fn open(&self, app: &Path) -> io::Result<()>;

    /// Whether what puts the new app in place says itself when it is done, by taking away
    /// what is known of the update. Until then the app may be a part of each.
    fn tells_its_end(&self) -> bool {
        false
    }

    /// Where to read more of an update that failed.
    fn log(&self) -> Option<PathBuf> {
        Paths::current().map(|paths| paths.daemon_log())
    }

    /// Where the new app waits: beside the old one, on the same disk, and not
    /// under an app's name, or macOS would take it for another hideCore.
    fn waiting(&self, app: &Path) -> PathBuf {
        let name = app.file_name().unwrap_or_default().to_string_lossy();
        app.with_file_name(format!(".{name}.update"))
    }

    /// Stops the engine, puts `new` in the place of `app` and opens it.
    fn replace(&self, app: &Path, new: &Path) -> Result<(), Failure> {
        if let Err(error) = self.stop(app).and_then(|()| exchange(app, new)) {
            // As it was: what cannot start again says so by itself.
            let _ = self.start(app);
            return Err(Failure::Kept(error));
        }
        self.open(app).map_err(Failure::Replaced)
    }

    /// Removes what waits: a folder or, for an AppImage, a file.
    fn remove(&self, waiting: &Path) {
        let _ = fs::remove_file(waiting).or_else(|_| fs::remove_dir_all(waiting));
    }
}

/// Updates one installed app.
pub struct Updater {
    platform: Box<dyn Platform>,
    /// Found once: after the exchange, this process runs from elsewhere.
    app: PathBuf,
    current: Version,
    /// Where GitHub tells of the latest release.
    feed: String,
    /// For the download.
    folder: PathBuf,
    /// One preparation at a time: a cancelled one takes a moment to end.
    busy: Mutex<()>,
}

/// A version that is ready to take the app's place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ready {
    pub version: Version,
}

/// Why the app is still the old one, or has to be opened by hand.
#[derive(Debug)]
pub enum Failure {
    /// Nothing was touched, and the new one still waits: the user's settings are wrong, and
    /// no engine would start with them.
    NotYet(io::Error),
    /// The old app is in place. The engine was started again if it had to be.
    Kept(io::Error),
    /// The new one is in place, and could not be opened.
    Replaced(io::Error),
}

impl Updater {
    pub fn new(
        platform: Box<dyn Platform>,
        app: PathBuf,
        current: Version,
        feed: String,
        folder: PathBuf,
    ) -> Self {
        Self {
            platform,
            app,
            current,
            feed,
            folder,
            busy: Mutex::new(()),
        }
    }

    /// For the app this process runs from. `None` where there is nothing to
    /// update yet.
    #[cfg(target_os = "macos")]
    pub fn of_this_app() -> Option<Self> {
        macos::updater()
    }

    #[cfg(target_os = "linux")]
    pub fn of_this_app() -> Option<Self> {
        linux::updater()
    }

    #[cfg(windows)]
    pub fn of_this_app() -> Option<Self> {
        windows::updater()
    }

    pub fn current(&self) -> &Version {
        &self.current
    }

    /// Why this app cannot replace itself: the user can still get the
    /// release from its page.
    pub fn obstacle(&self) -> Option<String> {
        self.platform.obstacle(&self.app)
    }

    /// The latest release, if it is newer than this app.
    pub fn look(&self) -> io::Result<Option<Release>> {
        self.newer_than(&self.current)
    }

    /// The same, after an update that did not finish: this app may have the number of the
    /// new one already, and other parts of the old one.
    pub fn look_again(&self, unfinished: &Unfinished) -> io::Result<Option<Release>> {
        self.newer_than(&unfinished.from)
    }

    fn newer_than(&self, version: &Version) -> io::Result<Option<Release>> {
        release::latest(&self.feed, version, self.platform.package())
    }

    /// Beside the folder for the download, which goes when the app starts.
    fn mark(&self) -> PathBuf {
        self.folder.with_file_name("unfinished-update")
    }

    /// The last update, if it did not end well and nobody has put it right since. It says so
    /// until [`Self::forget`].
    pub fn unfinished(&self) -> Option<Unfinished> {
        let found = Unfinished::read(&self.mark());
        let still = found.filter(|update| {
            // Where the new one comes part by part, this may be a version in between: one that
            // was cut, tried again with a newer one and cut again.
            update.from == self.current
                || (self.platform.tells_its_end()
                    && (&update.from..=&update.wanted).contains(&&self.current))
        });
        if still.is_none() {
            self.forget();
        }
        still
    }

    /// The user knows of it, or tries again.
    pub fn forget(&self) {
        let _ = fs::remove_file(self.mark());
    }

    /// Where to read more of an update that failed, if there is such a file.
    pub fn log(&self) -> Option<PathBuf> {
        self.platform.log().filter(|log| log.is_file())
    }

    fn waiting(&self) -> PathBuf {
        self.platform.waiting(&self.app)
    }

    /// Removes what an update left behind: the old app, or a new one that
    /// never took its place. For when the app starts.
    pub fn clean(&self) {
        let _busy = self.busy.lock().expect("never poisoned");
        self.remove_leftovers();
    }

    fn remove_leftovers(&self) {
        self.remove_waiting();
        let _ = fs::remove_dir_all(&self.folder);
    }

    fn remove_waiting(&self) {
        self.platform.remove(&self.waiting());
    }

    /// Downloads a release, checks it and leaves it ready beside the app.
    /// `progress` gets the bytes so far. Setting `cancel` ends it soon.
    pub fn prepare(
        &self,
        release: &Release,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> io::Result<Ready> {
        let _busy = self.busy.lock().expect("never poisoned");
        self.remove_leftovers();
        let result = self.make_ready(release, cancel, progress);
        // The package has done its part either way.
        let _ = fs::remove_dir_all(&self.folder);
        if result.is_err() {
            self.remove_waiting();
        }
        result
    }

    fn make_ready(
        &self,
        release: &Release,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> io::Result<Ready> {
        if let Some(obstacle) = self.obstacle() {
            return Err(io::Error::other(obstacle));
        }
        let package = release
            .package
            .as_ref()
            .ok_or_else(|| io::Error::other("this release has nothing for this system"))?;
        fs::create_dir_all(&self.folder)?;
        let file = self
            .folder
            .join(format!("hideCore{}", self.platform.package()));
        package::download(package, &self.feed, &file, cancel, progress)?;
        let new = self.waiting();
        self.platform.unpack(&file, &new)?;
        cancelled(cancel)?;
        self.platform.check(&self.app, &new, &release.version)?;
        // All of it, before it can be what the user has.
        package::flush(&new)?;
        cancelled(cancel)?;
        Ok(Ready {
            version: release.version.clone(),
        })
    }

    /// Stops the engine, puts the new app in the place of this one and opens
    /// it. This process has to quit then.
    pub fn apply(&self, ready: &Ready) -> Result<(), Failure> {
        let _busy = self.busy.lock().expect("never poisoned");
        self.platform.settings().map_err(Failure::NotYet)?;
        // From here on this app can be gone at any moment. Without a place to write that
        // down, the update is as good.
        // After one that was cut, this app may have the new number beside parts of the old one.
        // The version from before stays the one to be newer than.
        let before = self.unfinished().map(|update| update.from);
        let from = before.filter(|before| *before < self.current);
        let mut update = Unfinished {
            from: from.unwrap_or_else(|| self.current.clone()),
            wanted: ready.version.clone(),
            reason: None,
        };
        let _ = update.write(&self.mark());
        let new = self.waiting();
        // It may have waited for days, where others can write too.
        let result = self
            .platform
            .check(&self.app, &new, &ready.version)
            .map_err(Failure::Kept)
            .and_then(|()| self.platform.replace(&self.app, &new));
        match &result {
            Err(Failure::Kept(error)) => {
                // Who did the work may have said why, and knows better.
                let said = Unfinished::read(&self.mark()).and_then(|update| update.reason);
                if said.is_none() {
                    update.reason = Some(error.to_string());
                    let _ = update.write(&self.mark());
                }
            }
            _ => self.forget(),
        }
        result
    }
}

fn cancelled(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

/// What [`Platform::settings`] is on every system.
fn read_settings() -> io::Result<()> {
    let paths = Paths::current().ok_or_else(|| io::Error::other("no home folder"))?;
    hidecore_client::config::check(&paths).map(drop)
}

/// Gives each folder or file the other's name, in one step: there is never a moment
/// without an app.
#[cfg(unix)]
fn exchange(app: &Path, new: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, app, CWD, new, RenameFlags::EXCHANGE).map_err(|error| match error {
        rustix::io::Errno::NOTSUP | rustix::io::Errno::INVAL => io::Error::other(
            "the disk hideCore is on cannot replace an app safely: get the new version from its page",
        ),
        error => error.into(),
    })?;
    if let Some(folder) = app.parent().and_then(|folder| fs::File::open(folder).ok()) {
        let _ = folder.sync_all();
    }
    Ok(())
}

#[cfg(not(unix))]
fn exchange(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
