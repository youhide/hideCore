//! Whether hideCore is there at login, on Linux and Windows (ADR 0035). On Linux systemd
//! starts the daemon if its service is enabled, and the desktop opens the app for its item in
//! the tray. Windows opens only the app, which starts the daemon. All of it goes by `[app]` in
//! `config.toml`, and follows it while the daemon runs, whoever changes the file. What runs is
//! not touched.

#[cfg(any(target_os = "linux", test))]
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use hidecore_core::autostart::Autostart;
use hidecore_core::config::{AppConfig, Config};
use hidecore_core::paths::Paths;
use notify::{Event, EventKind, RecursiveMode, Watcher};

#[cfg(target_os = "linux")]
const SERVICE: &str = "hidecore.service";

/// How long an editor may take to be done with the file.
const SETTLED: Duration = Duration::from_millis(200);

/// Keeps to the file from now on. Only as the user's service, and on Windows in a whole
/// hideCore: a daemon that somebody runs by hand is not what starts at login.
pub fn follow(paths: Paths) {
    if !is_the_users(&paths) {
        return;
    }
    std::thread::spawn(move || {
        if let Err(error) = keep(&paths.config_file, |app| apply(&paths, app)) {
            log!("following the start at login: {error}");
        }
    });
}

#[cfg(windows)]
fn is_the_users(paths: &Paths) -> bool {
    program(paths).is_some()
}

#[cfg(target_os = "linux")]
fn is_the_users(_: &Paths) -> bool {
    let cgroup = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    cgroup
        .lines()
        .any(|line| line.split('/').any(|part| part == SERVICE))
}

/// Tells `apply` what the file says, now and whenever that is something else.
fn keep(file: &Path, mut apply: impl FnMut(&AppConfig)) -> io::Result<()> {
    let (tell, told) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        // Reading it is an event too.
        if !event.is_ok_and(|event| matches!(event.kind, EventKind::Access(_))) {
            let _ = tell.send(());
        }
    })
    .map_err(io::Error::other)?;
    let mut watched: Vec<PathBuf> = Vec::new();
    let mut applied = None;
    loop {
        // First, so that no change comes between the look and the watch.
        let folders = folders(file);
        for gone in watched.iter().filter(|folder| !folders.contains(folder)) {
            let _ = watcher.unwatch(gone);
        }
        // Again also where it was: a folder that was replaced is another.
        for folder in &folders {
            watcher
                .watch(folder, RecursiveMode::NonRecursive)
                .map_err(io::Error::other)?;
        }
        watched = folders;
        // With a mistake in it, it stays as it was.
        if let Ok(config) = Config::load(file)
            && applied.as_ref() != Some(&config.app)
        {
            apply(&config.app);
            applied = Some(config.app);
        }
        if told.recv().is_err() {
            return Ok(());
        }
        while told.recv_timeout(SETTLED).is_ok() {}
    }
}

/// The folders to watch: the file's, and where it leads if it is a link. Of one that is
/// not there, the nearest that is.
fn folders(file: &Path) -> Vec<PathBuf> {
    let there = |path: &Path| {
        let folder = path.ancestors().skip(1).find(|folder| folder.is_dir());
        folder.map(Path::to_path_buf)
    };
    let mut folders: Vec<_> = there(file).into_iter().collect();
    if let Some(folder) = file.canonicalize().ok().and_then(|file| there(&file))
        && !folders.contains(&folder)
    {
        folders.push(folder);
    }
    folders
}

fn apply(paths: &Paths, app: &AppConfig) {
    #[cfg(target_os = "linux")]
    if let Err(error) = enable(app.login) {
        log!("the start at login: {error}");
    }
    let autostart = Autostart::current(paths);
    // On Windows also without its item: it is what starts the daemon.
    let opens = app.login && (cfg!(windows) || app.menu_bar);
    let program = program(paths).filter(|_| opens);
    let done = match program {
        Some(program) => autostart.put(&program),
        None => autostart.turn_off(),
    };
    if let Err(error) = done {
        log!("the app at login: {error}");
    }
}

/// Has systemd start the service at login, or not. One that runs does so on.
#[cfg(target_os = "linux")]
fn enable(on: bool) -> io::Result<()> {
    let systemctl = |verb| {
        Command::new("systemctl")
            .args(["--user", "--quiet", verb, SERVICE])
            .output()
    };
    if systemctl("is-enabled")?.status.success() == on {
        return Ok(());
    }
    let output = systemctl(if on { "enable" } else { "disable" })?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    Err(io::Error::other(format!("systemctl: {}", said.trim())))
}

/// The app beside this daemon, as the installer puts them. What Cargo builds is in no
/// folder of this name.
#[cfg(windows)]
fn program(_: &Paths) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let programs = exe.parent().filter(|folder| folder.ends_with("bin"))?;
    let program = programs.join("hidecore-ui.exe");
    program.is_file().then_some(program)
}

/// The app beside this daemon, by a path that stays when an AppImage is updated.
#[cfg(target_os = "linux")]
fn program(paths: &Paths) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let app = exe.parent()?.parent()?;
    let copy = paths.data_dir.join("app");
    let app = match copy.canonicalize() {
        Ok(real) if real == app => copy,
        _ => app.to_path_buf(),
    };
    let program = app.join("bin/hidecore-ui");
    program.is_file().then_some(program)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_hears_of_every_change_to_the_file() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join(".config/hidecore/config.toml");
        let (tell, told) = mpsc::channel();
        std::thread::spawn({
            let file = file.clone();
            move || {
                keep(&file, |app| {
                    let _ = tell.send((app.login, app.menu_bar));
                })
            }
        });
        let next = || told.recv_timeout(Duration::from_secs(10)).unwrap();
        let nothing = || assert!(told.recv_timeout(SETTLED * 3).is_err());
        // Neither the file nor its folders are there.
        assert_eq!(next(), (true, true));
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "[app]\nlogin = false\n").unwrap();
        assert_eq!(next(), (false, true));
        // Something else in it, a mistake, and the same again.
        fs::write(&file, "[app]\nlogin = false\n[vm]\ncpus = 2\n").unwrap();
        nothing();
        fs::write(&file, "[app]\nlogin = maybe\n").unwrap();
        nothing();
        // As editors and the app do it.
        let new = file.with_extension("new");
        fs::write(&new, "[app]\nmenu_bar = false\n").unwrap();
        fs::rename(&new, &file).unwrap();
        assert_eq!(next(), (true, false));
        // Making a link takes an administrator on Windows.
        #[cfg(unix)]
        follows_links(home.path(), &file, &new, &next);
        #[cfg(windows)]
        {
            fs::write(&file, "").unwrap();
            assert_eq!(next(), (true, true));
        }
        // Gone, with its folder, and there again.
        fs::remove_dir_all(file.parent().unwrap()).unwrap();
        nothing();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "[app]\nlogin = false\n").unwrap();
        assert_eq!(next(), (false, true));
    }

    /// A link into a folder of the user's.
    #[cfg(unix)]
    fn follows_links(home: &Path, file: &Path, new: &Path, next: &dyn Fn() -> (bool, bool)) {
        let kept = home.join("dotfiles");
        fs::create_dir(&kept).unwrap();
        fs::write(kept.join("hidecore.toml"), "[app]\nlogin = false\n").unwrap();
        std::os::unix::fs::symlink(kept.join("hidecore.toml"), new).unwrap();
        fs::rename(new, file).unwrap();
        assert_eq!(next(), (false, true));
        fs::write(kept.join("hidecore.toml"), "").unwrap();
        assert_eq!(next(), (true, true));
    }
}
