//! The Docker command line hideCore.app carries (`Contents/Resources/docker`:
//! `bin/docker` and `cli-plugins/docker-{compose,buildx}`), offered only
//! where the Mac has none: nothing the user installed is replaced.
//!
//! - Compose and buildx are linked into `~/.docker/cli-plugins`, the
//!   plugins folder Docker reads for each user, when no folder Docker reads
//!   has them.
//! - `docker` is linked as `~/.hidecore/bin/docker` when no `docker` is on
//!   the `PATH`; the user adds that folder to it.
//!
//! Links that point into a hideCore.app are hideCore's own: they follow the
//! app when it moves, and go when hideCore's data is deleted.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const PLUGINS: [&str; 2] = ["docker-compose", "docker-buildx"];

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

/// What was done, for the user.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Offered {
    pub plugins: Vec<&'static str>,
    /// `~/.hidecore/bin`, when `docker` was linked there and is not on the
    /// `PATH` yet.
    pub add_to_path: Option<PathBuf>,
}

/// Links the bundle's tools where they are missing.
pub fn offer(
    bundled: &Path,
    docker_config: &Path,
    data_dir: &Path,
    path: Option<&std::ffi::OsStr>,
) -> io::Result<Offered> {
    let mut offered = Offered::default();
    let user_plugins = docker_config.join("cli-plugins");
    for plugin in PLUGINS {
        let link = user_plugins.join(plugin);
        let ours = is_ours(&link);
        if !ours
            && plugin_dirs(docker_config)
                .iter()
                .any(|dir| dir.join(plugin).exists())
        {
            continue;
        }
        fs::create_dir_all(&user_plugins)?;
        if relink(&bundled.join("cli-plugins").join(plugin), &link)? && !ours {
            offered.plugins.push(plugin);
        }
    }

    let bin = data_dir.join("bin");
    let link = bin.join("docker");
    let on_path = |name: &str| {
        path.into_iter()
            .flat_map(std::env::split_paths)
            .filter(|dir| *dir != bin)
            .any(|dir| dir.join(name).is_file())
    };
    if is_ours(&link) || !on_path("docker") {
        fs::create_dir_all(&bin)?;
        relink(&bundled.join("bin").join("docker"), &link)?;
        let listed = path
            .into_iter()
            .flat_map(std::env::split_paths)
            .any(|dir| dir == bin);
        if !listed && !on_path("docker") {
            offered.add_to_path = Some(bin);
        }
    }
    Ok(offered)
}

/// Removes hideCore's links, leaving everything else alone.
pub fn withdraw(docker_config: &Path, data_dir: &Path) -> io::Result<()> {
    for link in PLUGINS
        .iter()
        .map(|plugin| docker_config.join("cli-plugins").join(plugin))
        .chain([data_dir.join("bin").join("docker")])
    {
        if is_ours(&link) {
            fs::remove_file(link)?;
        }
    }
    Ok(())
}

/// The folders Docker reads plugins from, the user's first.
fn plugin_dirs(docker_config: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![docker_config.join("cli-plugins")];
    let extra = fs::read_to_string(docker_config.join("config.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|config| config.get("cliPluginsExtraDirs").cloned());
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

/// Points `link` at `target`, replacing hideCore's own link. Returns
/// whether it changed.
fn relink(target: &Path, link: &Path) -> io::Result<bool> {
    if fs::read_link(link).is_ok_and(|current| current == target) {
        return Ok(false);
    }
    if is_ours(link) {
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
    fn offers_only_what_is_missing() {
        let root = tempfile::tempdir().unwrap();
        let bundled = bundle(root.path());
        let docker_config = root.path().join(".docker");
        let data = root.path().join(".hidecore");
        // The user has buildx already, and a docker on the PATH.
        fs::create_dir_all(docker_config.join("cli-plugins")).unwrap();
        fs::write(docker_config.join("cli-plugins/docker-buildx"), "").unwrap();
        let usr_bin = root.path().join("usr-bin");
        fs::create_dir_all(&usr_bin).unwrap();
        fs::write(usr_bin.join("docker"), "").unwrap();

        let offered = offer(&bundled, &docker_config, &data, Some(usr_bin.as_os_str())).unwrap();
        assert_eq!(offered.plugins, ["docker-compose"]);
        assert_eq!(offered.add_to_path, None);
        assert!(is_ours(&docker_config.join("cli-plugins/docker-compose")));
        assert!(!is_ours(&docker_config.join("cli-plugins/docker-buildx")));
        assert!(!data.join("bin/docker").exists());

        // Again: nothing new, our link kept.
        let again = offer(&bundled, &docker_config, &data, Some(usr_bin.as_os_str())).unwrap();
        assert_eq!(again, Offered::default());

        withdraw(&docker_config, &data).unwrap();
        assert!(!docker_config.join("cli-plugins/docker-compose").exists());
        assert!(docker_config.join("cli-plugins/docker-buildx").exists());
    }

    #[test]
    fn links_docker_when_the_mac_has_none() {
        let root = tempfile::tempdir().unwrap();
        let bundled = bundle(root.path());
        let docker_config = root.path().join(".docker");
        let data = root.path().join(".hidecore");
        let offered = offer(&bundled, &docker_config, &data, Some("/nowhere".as_ref())).unwrap();
        assert_eq!(offered.plugins, ["docker-compose", "docker-buildx"]);
        assert_eq!(offered.add_to_path, Some(data.join("bin")));
        assert_eq!(
            fs::read_link(data.join("bin/docker")).unwrap(),
            bundled.join("bin/docker")
        );
        // Once the folder is on the PATH, nothing more to say.
        let path = std::env::join_paths([data.join("bin")]).unwrap();
        let offered = offer(&bundled, &docker_config, &data, Some(&path)).unwrap();
        assert_eq!(offered.add_to_path, None);
    }
}
