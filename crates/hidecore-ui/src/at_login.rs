//! An app that is opened at login, on Linux and Windows (ADR 0035): it is there for its item
//! in the tray, and no window opens. Where nobody would see the item, it ends.

use std::time::{Duration, Instant};

use hidecore_client::config;
use hidecore_client::control::Client;
use hidecore_core::config::AppConfig;
use hidecore_core::paths::Paths;
#[cfg(target_os = "linux")]
use zbus::blocking::{Connection, fdo::PropertiesProxy};
#[cfg(target_os = "linux")]
use zbus::names::InterfaceName;

/// How long the desktop may take to have a tray, and the daemon to start: both begin with
/// the session, as this does.
const PATIENCE: Duration = Duration::from_secs(60);
const LOOK: Duration = Duration::from_millis(500);

/// Waits until the item can be there. `false` where it will not be.
pub fn is_wanted() -> bool {
    let Some(paths) = Paths::current() else {
        return false;
    };
    // What opened this may be older than the choice, or the user's own by now.
    // With a mistake in the file the daemon does not start, and the item says why.
    let (app, wrong) = match config::check(&paths.config_file) {
        Ok((config, _)) => (config.app, false),
        Err(_) => (AppConfig::default(), true),
    };
    if !app.login {
        return false;
    }
    // Nothing else starts the daemon on Windows, whether the item shows or not.
    #[cfg(windows)]
    if let Some(command) = crate::daemon::command()
        && let Err(error) = crate::daemon::start_at_login(&command)
    {
        log::error!("hideCore did not start at login: {error}");
    }
    if !app.menu_bar {
        return false;
    }
    let deadline = Instant::now() + PATIENCE;
    // One that was stopped stays so: this is nobody's wish to start it.
    (wrong || wait(deadline, || Client::is_current(&paths.control_socket)))
        && wait(deadline, has_a_tray)
}

fn wait(deadline: Instant, is_there: impl Fn() -> bool) -> bool {
    loop {
        if is_there() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(LOOK);
    }
}

/// Windows has one, and puts our item in it again if the taskbar comes later.
#[cfg(windows)]
fn has_a_tray() -> bool {
    true
}

/// Whether somebody shows items such as ours. GNOME does not by itself.
#[cfg(target_os = "linux")]
fn has_a_tray() -> bool {
    const WATCHER: &str = "org.kde.StatusNotifierWatcher";
    let ask = || -> zbus::Result<bool> {
        let session = Connection::session()?;
        let watcher = PropertiesProxy::builder(&session)
            .destination(WATCHER)?
            .path("/StatusNotifierWatcher")?
            .build()?;
        let interface = InterfaceName::try_from(WATCHER)?;
        let there = watcher.get(interface, "IsStatusNotifierHostRegistered")?;
        Ok(bool::try_from(there)?)
    };
    ask().unwrap_or(false)
}
