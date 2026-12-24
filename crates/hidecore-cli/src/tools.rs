//! The Docker command line hideCore.app carries (`Contents/Resources/docker`:
//! `bin/docker` and `cli-plugins/docker-{compose,buildx}`), for computers that have
//! none: nothing the user installed is replaced.
//!
//! - Compose and buildx are linked into `~/.docker/cli-plugins`, the
//!   plugins folder Docker reads for each user, when no folder Docker reads
//!   has them.
//! - `docker` is linked into `~/.hidecore/bin`, and on a Mac so is `hidecore`.
//!   Terminals that find none have that folder at the end of their `PATH`
//!   ([`hidecore_client::terminal`]).
//!
//! - So is what keeps registry passwords in the keychain or the desktop's keyring. An
//!   engine that was removed leaves its name in Docker's configuration, and without a
//!   program of that name `docker pull` fails, for public images too.
//!
//! Links that point into a hideCore.app are hideCore's own: they follow the
//! app when it moves, and go when hideCore's data is deleted.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use hidecore_client::context;
use hidecore_client::terminal::{self, Found};

const PLUGINS: [&str; 2] = ["docker-compose", "docker-buildx"];

/// What comes before the name in Docker's configuration.
const KEEPER: &str = "docker-credential-";

/// The names that Docker's configuration may ask by for what keeps the passwords. Docker
/// Desktop's own program keeps them in the same place on a Mac.
#[cfg(not(target_os = "linux"))]
const KEEPER_NAMES: [&str; 2] = ["docker-credential-osxkeychain", "docker-credential-desktop"];
#[cfg(target_os = "linux")]
const KEEPER_NAMES: [&str; 2] = crate::keyring::NAMES;

/// Where such a program may be besides the `PATH`, which an app opened from the desktop
/// does not know.
const PROGRAMS: &[&str] = if cfg!(test) {
    &[]
} else {
    &["/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"]
};

/// Where the systems have the disks that come and go.
const DISKS: [&str; 4] = ["/Volumes", "/media", "/run/media", "/mnt"];

/// Where Docker looks for plugins besides the user's folder and the
/// folders its configuration adds.
const SYSTEM_PLUGIN_DIRS: &[&str] = if cfg!(test) {
    // What the computer has is not the tests'.
    &[]
} else {
    &[
        "/usr/local/lib/docker/cli-plugins",
        "/usr/local/libexec/docker/cli-plugins",
        "/usr/lib/docker/cli-plugins",
        "/usr/libexec/docker/cli-plugins",
    ]
};

/// Links the bundle's tools where they are missing. Returns the plugins that Docker
/// did not have before.
pub fn offer(
    bundled: &Path,
    docker_config: &Path,
    data_dir: &Path,
) -> io::Result<Vec<&'static str>> {
    // First, and whatever becomes of the plugins: without it there is no `docker`.
    offer_commands(bundled, docker_config, data_dir)?;
    let mut offered = Vec::new();
    let user_plugins = docker_config.join("cli-plugins");
    for plugin in PLUGINS {
        let link = user_plugins.join(plugin);
        let ours = is_ours(&link);
        // Such a link is the user's also while what it leads to cannot be seen.
        let theirs = link.is_symlink() && !leads_nowhere(&link);
        let has = |dir: &PathBuf| dir.join(plugin).exists();
        if !ours && (theirs || plugin_dirs(docker_config).iter().any(has)) {
            continue;
        }
        fs::create_dir_all(&user_plugins)?;
        if relink(&bundled.join("cli-plugins").join(plugin), &link)? && !ours {
            offered.push(plugin);
        }
    }

    Ok(offered)
}

/// Where the user's terminals are to find the commands.
pub fn folder(_: &Path, data_dir: &Path) -> PathBuf {
    terminal::folder(data_dir)
}

/// Sees to it that they do.
pub fn offer_to_terminals(_: &Path, data_dir: &Path, home: &Path) -> io::Result<Found> {
    terminal::offer(data_dir, home, &terminal::commands(data_dir))
}

fn offer_commands(bundled: &Path, docker_config: &Path, data_dir: &Path) -> io::Result<()> {
    let bin = terminal::folder(data_dir);
    fs::create_dir_all(&bin)?;
    relink(&bundled.join("bin").join("docker"), &bin.join("docker"))?;
    // On Linux a package has it on the `PATH`, and an AppImage puts it here itself.
    if cfg!(target_os = "macos")
        && let Some(contents) = bundled.ancestors().nth(2)
    {
        relink(&contents.join("MacOS/hidecore"), &bin.join("hidecore"))?;
    }
    let keeper = keeper(bundled);
    if keeper.exists() {
        for name in KEEPER_NAMES {
            let link = bin.join(name);
            // One that somebody put there does the same.
            if is_ours(&link) || !link.exists() && is_wanted(name, docker_config) {
                relink(&keeper, &link)?;
            }
        }
    }
    Ok(())
}

/// The program that keeps the passwords. On Linux it is `hidecore` itself.
fn keeper(bundled: &Path) -> PathBuf {
    if cfg!(target_os = "linux") {
        bundled.with_file_name("bin").join("hidecore")
    } else {
        bundled.join("bin").join(KEEPER_NAMES[0])
    }
}

/// Docker takes to one of the names as soon as it finds it. So where it has not yet, the
/// keyring has to be there: without one no password could be kept.
#[cfg(target_os = "linux")]
fn is_wanted(name: &str, docker_config: &Path) -> bool {
    name != crate::keyring::DETECTED
        || keeper_in_use(docker_config).as_deref() == Some(name)
        || !cfg!(test) && crate::keyring::is_open()
}

#[cfg(not(target_os = "linux"))]
fn is_wanted(_: &str, _: &Path) -> bool {
    true
}

/// The program that Docker's configuration has the passwords kept by.
fn keeper_in_use(docker_config: &Path) -> Option<String> {
    let store = config(docker_config)?
        .get("credsStore")?
        .as_str()?
        .to_owned();
    (!store.is_empty()).then(|| format!("{KEEPER}{store}"))
}

/// Has Docker's configuration ask no more for a program that goes with hideCore: every
/// `docker pull` would fail.
fn leave_no_keeper(docker_config: &Path) -> io::Result<()> {
    let Some(name) = keeper_in_use(docker_config) else {
        return Ok(());
    };
    // What the computer has is not the tests'.
    let path = std::env::var_os("PATH").filter(|_| !cfg!(test));
    let path = path.unwrap_or_default();
    let mut folders = std::env::split_paths(&path).chain(PROGRAMS.iter().map(PathBuf::from));
    if folders.any(|folder| folder.join(&name).exists()) {
        return Ok(());
    }
    context::change(docker_config, |config| {
        config.remove("credsStore");
    })
}

/// Removes hideCore's links, leaving everything else alone.
pub fn withdraw(docker_config: &Path, data_dir: &Path) -> io::Result<()> {
    let bin = terminal::folder(data_dir);
    let mut kept_passwords = false;
    for name in KEEPER_NAMES {
        let link = bin.join(name);
        if is_ours(&link) {
            kept_passwords |= keeper_in_use(docker_config).as_deref() == Some(name);
            fs::remove_file(link)?;
        }
    }
    for link in PLUGINS
        .iter()
        .map(|plugin| docker_config.join("cli-plugins").join(plugin))
        .chain([bin.join("docker")])
        .chain(cfg!(target_os = "macos").then(|| bin.join("hidecore")))
    {
        if is_ours(&link) {
            fs::remove_file(link)?;
        }
    }
    if kept_passwords {
        leave_no_keeper(docker_config)?;
    }
    Ok(())
}

fn config(docker_config: &Path) -> Option<serde_json::Value> {
    let text = fs::read_to_string(docker_config.join("config.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// The folders Docker reads plugins from, the user's first.
fn plugin_dirs(docker_config: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![docker_config.join("cli-plugins")];
    let extra = config(docker_config);
    let extra = extra.and_then(|config| config.get("cliPluginsExtraDirs").cloned());
    if let Some(serde_json::Value::Array(extra)) = extra {
        dirs.extend(
            extra
                .iter()
                .filter_map(|dir| dir.as_str())
                .map(PathBuf::from),
        );
    }
    dirs.extend(SYSTEM_PLUGIN_DIRS.iter().map(PathBuf::from));
    dirs
}

/// A link into a hideCore.app or, on Linux, a folder of hideCore's, even one
/// that moved away.
fn is_ours(link: &Path) -> bool {
    fs::read_link(link).is_ok_and(|target| {
        target.components().any(|part| {
            let part = part.as_os_str();
            // Elsewhere such a folder may be anybody's, like a clone of the sources.
            part == "hideCore.app"
                // An AppImage's is in the data folder, `.hidecore`.
                || cfg!(target_os = "linux")
                    && part.to_str().is_some_and(|part| {
                        part.trim_start_matches('.').eq_ignore_ascii_case("hidecore")
                    })
        })
    })
}

/// Whether this is a link and what it leads to is gone, and not only out of sight: in a
/// folder that is closed to hideCore, or on a disk that is not there now.
fn leads_nowhere(link: &Path) -> bool {
    if !link.is_symlink() || !matches!(link.try_exists(), Ok(false)) {
        return false;
    }
    let mut at = link.to_owned();
    while let Ok(target) = fs::read_link(&at) {
        // It may be relative to the folder of the link.
        at = at.parent().unwrap_or(Path::new("/")).join(target);
        if DISKS.iter().any(|disks| at.starts_with(disks)) {
            return false;
        }
    }
    true
}

/// Points `link` at `target`, replacing hideCore's own link, and one that leads
/// nowhere: an engine that was removed leaves such links. Returns whether it changed.
fn relink(target: &Path, link: &Path) -> io::Result<bool> {
    if fs::read_link(link).is_ok_and(|current| current == target) {
        return Ok(false);
    }
    if is_ours(link) || leads_nowhere(link) {
        fs::remove_file(link)?;
    }
    std::os::unix::fs::symlink(target, link)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(root: &Path) -> PathBuf {
        let bundled = root.join("hideCore.app/Contents/Resources/docker");
        fs::create_dir_all(bundled.join("bin")).unwrap();
        fs::create_dir_all(bundled.join("cli-plugins")).unwrap();
        for file in [
            "bin/docker",
            "cli-plugins/docker-compose",
            "cli-plugins/docker-buildx",
        ] {
            fs::write(bundled.join(file), "").unwrap();
        }
        bundled
    }

    #[test]
    fn what_a_removed_engine_left_is_in_nobody_s_way() {
        let root = tempfile::tempdir().unwrap();
        let bundled = bundle(root.path());
        let (docker_config, data) = (root.path().join(".docker"), root.path().join("data"));
        let plugins = docker_config.join("cli-plugins");
        fs::create_dir_all(&plugins).unwrap();
        // A link of its own, to an app that is gone.
        let left = plugins.join("docker-compose");
        std::os::unix::fs::symlink("/Applications/Gone.app/docker-compose", &left).unwrap();
        let offered = offer(&bundled, &docker_config, &data).unwrap();
        assert_eq!(offered, PLUGINS);
        assert!(left.exists() && is_ours(&left));
        assert!(data.join("bin/docker").exists());
    }

    #[test]
    fn a_link_to_what_is_only_out_of_sight_stays() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = tempfile::tempdir().unwrap();
        let bundled = bundle(root.path());
        let (docker_config, data) = (root.path().join(".docker"), root.path().join("data"));
        let plugins = docker_config.join("cli-plugins");
        fs::create_dir_all(&plugins).unwrap();
        let link = plugins.join("docker-compose");
        let closed = root.path().join("closed");
        fs::create_dir(&closed).unwrap();
        fs::write(closed.join("docker-compose"), "").unwrap();
        // Links that lead through another one, and round and round.
        let (disk, round) = (root.path().join("disk"), root.path().join("round"));
        symlink("/Volumes/No such disk/docker-compose", &disk).unwrap();
        symlink(&round, &round).unwrap();
        let away = PathBuf::from("/Volumes/No such disk/docker-compose");
        for target in [closed.join("docker-compose"), away, disk, round] {
            let _ = fs::remove_file(&link);
            symlink(&target, &link).unwrap();
            // Nothing is closed to root, who then sees it.
            fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
            let offered = offer(&bundled, &docker_config, &data);
            fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
            assert!(!offered.unwrap().contains(&"docker-compose"), "{target:?}");
            assert_eq!(fs::read_link(&link).unwrap(), target);
        }
        assert!(data.join("bin/docker").exists());
    }

    #[test]
    fn passwords_stay_in_the_keychain_when_another_engine_goes() {
        let root = tempfile::tempdir().unwrap();
        let bundled = bundle(root.path());
        let (docker_config, data) = (root.path().join(".docker"), root.path().join("data"));
        // One for development may have none.
        offer(&bundled, &docker_config, &data).unwrap();
        for name in KEEPER_NAMES {
            assert!(!data.join("bin").join(name).is_symlink());
        }

        let program = keeper(&bundled);
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::write(&program, "").unwrap();
        // On Linux Docker finds this one by itself: it is there for who has it already.
        fs::create_dir_all(&docker_config).unwrap();
        let store = KEEPER_NAMES[0].strip_prefix(KEEPER).unwrap();
        let config = docker_config.join("config.json");
        fs::write(&config, format!(r#"{{"credsStore":"{store}"}}"#)).unwrap();
        let own = data.join("bin/docker-credential-desktop");
        fs::write(&own, "the user's").unwrap();
        offer(&bundled, &docker_config, &data).unwrap();
        let link = data.join("bin").join(KEEPER_NAMES[0]);
        assert_eq!(fs::read_link(&link).unwrap(), program);
        assert_eq!(fs::read_to_string(&own).unwrap(), "the user's");
        fs::remove_file(&own).unwrap();
        offer(&bundled, &docker_config, &data).unwrap();
        assert_eq!(fs::read_link(&own).unwrap(), program);

        withdraw(&docker_config, &data).unwrap();
        assert_eq!(fs::read_dir(data.join("bin")).unwrap().count(), 0);
        // What hideCore leaves behind asks for no program that is gone.
        assert_eq!(fs::read_to_string(&config).unwrap().trim(), "{}");
    }

    #[test]
    fn a_keeper_of_somebody_else_s_stays_in_use() {
        let root = tempfile::tempdir().unwrap();
        let bundled = bundle(root.path());
        let (docker_config, data) = (root.path().join(".docker"), root.path().join("data"));
        fs::create_dir_all(&docker_config).unwrap();
        let text = r#"{"credsStore":"pass"}"#;
        fs::write(docker_config.join("config.json"), text).unwrap();
        let program = keeper(&bundled);
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::write(&program, "").unwrap();
        offer(&bundled, &docker_config, &data).unwrap();
        let detected = data.join("bin").join(KEEPER_NAMES[0]);
        assert_eq!(detected.is_symlink(), !cfg!(target_os = "linux"));
        withdraw(&docker_config, &data).unwrap();
        let left = fs::read_to_string(docker_config.join("config.json")).unwrap();
        assert_eq!(left, text);
    }

    #[test]
    fn offers_only_what_is_missing() {
        let root = tempfile::tempdir().unwrap();
        let bundled = bundle(root.path());
        let docker_config = root.path().join(".docker");
        let data = root.path().join(".hidecore");
        // The user has buildx already.
        fs::create_dir_all(docker_config.join("cli-plugins")).unwrap();
        fs::write(docker_config.join("cli-plugins/docker-buildx"), "").unwrap();

        let offered = offer(&bundled, &docker_config, &data).unwrap();
        assert_eq!(offered, ["docker-compose"]);
        assert!(is_ours(&docker_config.join("cli-plugins/docker-compose")));
        assert!(!is_ours(&docker_config.join("cli-plugins/docker-buildx")));
        assert_eq!(
            fs::read_link(data.join("bin/docker")).unwrap(),
            bundled.join("bin/docker")
        );
        let program = fs::read_link(data.join("bin/hidecore")).ok();
        let expected = root.path().join("hideCore.app/Contents/MacOS/hidecore");
        assert_eq!(program, cfg!(target_os = "macos").then_some(expected));

        // Again: nothing new, our links kept.
        assert!(offer(&bundled, &docker_config, &data).unwrap().is_empty());

        withdraw(&docker_config, &data).unwrap();
        assert!(!docker_config.join("cli-plugins/docker-compose").exists());
        assert!(docker_config.join("cli-plugins/docker-buildx").exists());
        assert_eq!(fs::read_dir(data.join("bin")).unwrap().count(), 0);
    }
}
