//! `hidecored` as a service of the user's systemd (ADR 0028).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use hidecore_core::paths::Paths;

use super::{quit_daemon, wait_until_gone};

/// What this kind of computer is called.
pub const COMPUTER: &str = "computer";
/// What the engine runs in.
pub const HOST: &str = "engine";
/// Where the app has Docker's tools.
pub const TOOLS: &str = "docker";

const SERVICE: &str = "hidecore.service";

/// The folder hideCore is in: its programs in `bin`, the guest in `guest`.
pub fn app() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let app = exe.parent().and_then(Path::parent);
    let whole = app.filter(|app| app.join("guest/hidecore-guest").is_file());
    whole.map(Path::to_path_buf).ok_or_else(|| {
        io::Error::other(
            "not in hideCore's folder: run the app's own hidecore \
             (scripts/bundle-linux.sh builds one), or run hidecored yourself",
        )
    })
}

/// Starts this app's daemon, in the place of one of another version.
pub fn start(paths: &Paths, app: &Path) -> io::Result<()> {
    // One that somebody runs by hand.
    if !is_on() {
        quit_daemon(paths)?;
    }
    let file = unit_file()?;
    fs::create_dir_all(file.parent().expect("systemd's folder"))?;
    fs::write(&file, unit(&app.join("bin/hidecored"))?)?;
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", "--quiet", SERVICE])?;
    systemctl(&["restart", SERVICE])
}

/// Stops the daemon. `false` where none runs.
pub fn stop(paths: &Paths) -> io::Result<bool> {
    let file = unit_file()?;
    if !file.exists() {
        return quit_daemon(paths);
    }
    let on = is_on();
    systemctl(&["disable", "--quiet", "--now", SERVICE])?;
    fs::remove_file(file)?;
    systemctl(&["daemon-reload"])?;
    wait_until_gone(paths)?;
    Ok(on)
}

/// Whether systemd keeps the daemon running.
pub fn is_on() -> bool {
    let asked = Command::new("systemctl")
        .args(["--user", "--quiet", "is-active", SERVICE])
        .status();
    asked.is_ok_and(|status| status.success())
}

/// Opens a file in the user's editor and waits.
pub fn editor() -> Command {
    // Debian's name for whichever is there; others have `vi`.
    let found = ["/usr/bin/sensible-editor", "/usr/bin/nano"]
        .into_iter()
        .find(|editor| Path::new(editor).exists());
    Command::new(found.unwrap_or("vi"))
}

/// Deletes the data folder. Files in it belong to the users of containers,
/// which only the box's launcher may touch.
pub fn remove_data(folder: &Path) -> io::Result<()> {
    if !folder.exists() {
        return Ok(());
    }
    let status = Command::new(app()?.join("guest/hidecore-guest"))
        .arg("box-delete")
        .arg(folder)
        .status()?;
    if status.success() {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "{} could not be deleted",
        folder.display()
    )))
}

fn unit_file() -> io::Result<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|config| config.is_absolute())
        .or_else(|| Some(std::env::home_dir()?.join(".config")))
        .ok_or_else(|| io::Error::other("no home folder"))?;
    Ok(config.join("systemd/user").join(SERVICE))
}

/// The service that runs `daemon`. It has the cgroups of the engine to itself
/// (`Delegate`), and stops the engine itself before the rest is killed.
fn unit(daemon: &Path) -> io::Result<String> {
    let daemon = daemon
        .to_str()
        .filter(|path| !path.contains(['"', '\\', '\n']))
        .ok_or_else(|| io::Error::other("systemd cannot run a program from this folder"))?
        // systemd's own expansions.
        .replace('%', "%%")
        .replace('$', "$$");
    Ok(format!(
        "[Unit]\n\
         Description=hideCore, containers without root\n\
         \n\
         [Service]\n\
         ExecStart=\"{daemon}\"\n\
         Delegate=yes\n\
         KillMode=mixed\n\
         TimeoutStopSec=30\n\
         Restart=on-failure\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    ))
}

fn systemctl(args: &[&str]) -> io::Result<()> {
    let output = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .output()
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => io::Error::other(
                "hideCore is a service of systemd, which this computer does not have",
            ),
            _ => error,
        })?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    Err(io::Error::other(format!("systemctl: {}", said.trim())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_service() {
        let unit = unit(Path::new("/opt/100% mine/bin/hidecored")).unwrap();
        assert!(unit.contains("\nExecStart=\"/opt/100%% mine/bin/hidecored\"\n"));
        assert!(unit.contains("\nDelegate=yes\n"));
        assert!(super::unit(Path::new("/a\nb")).is_err());
    }
}
