//! The Docker command line that hideCore brings to Windows, in its own folder:
//! `docker\bin\docker.exe`, and Compose and buildx in a folder each. Nothing the user
//! installed is replaced.
//!
//! Terminals find `hidecore` and `docker` by the user's `PATH` ([`path`]). Docker is told of
//! the plugins that it finds nowhere else in its own configuration: making a link takes an
//! administrator on Windows. It looks there before anywhere else, so each has a folder for
//! itself, and one that the user installs later is seen to at hideCore's next start.

#[path = "windows/path.rs"]
mod path;

use std::env::var_os;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use hidecore_client::{context, logins};
use serde_json::Value;

pub use path::{folder, offer_to_terminals};

/// What `docker` calls them, and their folders here.
const PLUGINS: [(&str, &str); 2] = [("docker-compose", "compose"), ("docker-buildx", "buildx")];

/// Docker's name for more folders to look for plugins in.
const EXTRA: &str = "cliPluginsExtraDirs";

/// Tells Docker of the plugins it has nowhere else. Returns those it did not have before.
pub fn offer(bundled: &Path, docker_config: &Path, _: &Path) -> io::Result<Vec<&'static str>> {
    if keeper(bundled).exists() {
        // Docker works without, and a file that cannot be written is told of with the context.
        let _ = logins::have_docker_look(docker_config);
    }
    offer_beside(bundled, docker_config, &everyones())
}

fn offer_beside(
    bundled: &Path,
    docker_config: &Path,
    everyones: &[PathBuf],
) -> io::Result<Vec<&'static str>> {
    let now = extra_folders(docker_config);
    let (ours, theirs): (Vec<_>, Vec<_>) = now.iter().cloned().partition(|folder| is_ours(folder));
    let mut elsewhere: Vec<_> = theirs.iter().map(PathBuf::from).collect();
    elsewhere.push(docker_config.join("cli-plugins"));
    elsewhere.extend_from_slice(everyones);
    let (mut wanted, mut offered) = (theirs, Vec::new());
    for (plugin, folder) in PLUGINS {
        let file = format!("{plugin}.exe");
        let folder = bundled.join(folder);
        let has = |one: &PathBuf| one.join(&file).is_file();
        if elsewhere.iter().any(has) || !has(&folder) {
            continue;
        }
        let folder = folder.to_string_lossy().into_owned();
        if !ours.iter().any(|one| Path::new(one).join(&file).is_file()) {
            offered.push(plugin);
        }
        wanted.push(folder);
    }
    if wanted != now {
        tell(docker_config, wanted)?;
    }
    Ok(offered)
}

/// Takes back what was told to Docker and to the terminals.
pub fn withdraw(docker_config: &Path, data_dir: &Path) -> io::Result<()> {
    let docker = forget(docker_config);
    let keeper = match own_folder() {
        Some(own) => forget_keeper(docker_config, &own),
        None => Ok(()),
    };
    path::withdraw(data_dir).and(docker).and(keeper)
}

/// Keeps the passwords of registries, beside `docker.exe`.
fn keeper(bundled: &Path) -> PathBuf {
    bundled
        .join("bin")
        .join(format!("{}.exe", logins::DETECTED))
}

/// Terminals find ours no more.
fn forget_keeper(docker_config: &Path, bundled: &Path) -> io::Result<()> {
    let in_use = logins::keeper_in_use(docker_config);
    if !keeper(bundled).exists() || in_use.as_deref() != Some(logins::DETECTED) {
        return Ok(());
    }
    // What the computer has is not the tests'.
    let path = std::env::var_os("PATH").filter(|_| !cfg!(test));
    let path = path.unwrap_or_default();
    let ours = bundled.join("bin");
    let folders: Vec<_> = std::env::split_paths(&path)
        .filter(|folder| *folder != ours)
        .collect();
    logins::leave_none_but_in(docker_config, &folders)
}

fn forget(docker_config: &Path) -> io::Result<()> {
    let now = extra_folders(docker_config);
    let theirs: Vec<_> = now.iter().filter(|one| !is_ours(one)).cloned().collect();
    if theirs == now {
        return Ok(());
    }
    tell(docker_config, theirs)
}

fn extra_folders(docker_config: &Path) -> Vec<String> {
    let config = fs::read_to_string(docker_config.join("config.json")).ok();
    let config = config.and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let Some(Value::Array(folders)) = config.and_then(|config| config.get(EXTRA).cloned()) else {
        return Vec::new();
    };
    let folders = folders.iter().filter_map(Value::as_str);
    folders.map(str::to_owned).collect()
}

fn tell(docker_config: &Path, folders: Vec<String>) -> io::Result<()> {
    context::change(docker_config, |config| {
        if folders.is_empty() {
            config.remove(EXTRA);
        } else {
            config.insert(EXTRA.to_owned(), folders.into());
        }
    })
}

/// `docker` in the folder of this hideCore.
fn own_folder() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().nth(2).map(|app| app.join("docker"))
}

/// One in this hideCore, or in another, even one that is gone.
fn is_ours(folder: &str) -> bool {
    if own_folder().is_some_and(|here| Path::new(folder).starts_with(here)) {
        return true;
    }
    let folder = folder.to_lowercase();
    PLUGINS
        .iter()
        .any(|(_, name)| folder.ends_with(&format!(r"\hidecore\docker\{name}")))
}

/// Where Docker looks for the plugins of all users.
fn everyones() -> Vec<PathBuf> {
    ["ProgramData", "ProgramFiles"]
        .into_iter()
        .filter_map(var_os)
        .map(|folder| PathBuf::from(folder).join("Docker").join("cli-plugins"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Computer {
        _root: tempfile::TempDir,
        bundled: PathBuf,
        docker: PathBuf,
        everyones: PathBuf,
    }

    fn computer() -> Computer {
        let root = tempfile::tempdir().unwrap();
        let bundled = root.path().join("hideCore").join("docker");
        for (plugin, folder) in PLUGINS {
            fs::create_dir_all(bundled.join(folder)).unwrap();
            fs::write(bundled.join(folder).join(format!("{plugin}.exe")), "").unwrap();
        }
        Computer {
            bundled,
            docker: root.path().join(".docker"),
            everyones: root.path().join("everyones"),
            _root: root,
        }
    }

    impl Computer {
        fn offer(&self) -> Vec<&'static str> {
            let everyones = std::slice::from_ref(&self.everyones);
            offer_beside(&self.bundled, &self.docker, everyones).unwrap()
        }

        fn ours(&self, name: &str) -> String {
            self.bundled.join(name).to_string_lossy().into_owned()
        }

        fn config(&self) -> String {
            fs::read_to_string(self.docker.join("config.json")).unwrap()
        }
    }

    #[test]
    fn docker_hears_of_what_it_does_not_have() {
        let computer = computer();
        fs::create_dir_all(&computer.docker).unwrap();
        let before = "{\n\t\"cliPluginsExtraDirs\": [\n\t\t\"D:\\\\mine\"\n\t]\n}";
        fs::write(computer.docker.join("config.json"), before).unwrap();
        // Docker's own packages put it there for all users.
        fs::create_dir_all(&computer.everyones).unwrap();
        fs::write(computer.everyones.join("docker-buildx.exe"), "").unwrap();
        assert_eq!(computer.offer(), ["docker-compose"]);
        let both = [r"D:\mine".to_owned(), computer.ours("compose")];
        assert_eq!(extra_folders(&computer.docker), both);
        assert!(computer.offer().is_empty());
        assert_eq!(extra_folders(&computer.docker), both);
        // The user installs one, which is not to be hidden by ours.
        let plugins = computer.docker.join("cli-plugins");
        fs::create_dir_all(&plugins).unwrap();
        fs::write(plugins.join("docker-compose.exe"), "").unwrap();
        assert!(computer.offer().is_empty());
        assert_eq!(computer.config(), before);
        forget(&computer.docker).unwrap();
        assert_eq!(computer.config(), before);
    }

    #[test]
    fn docker_asks_no_more_for_a_keeper_that_went() {
        let computer = computer();
        fs::create_dir_all(&computer.docker).unwrap();
        let config = computer.docker.join("config.json");
        let kept = r#"{"auths":{"example.org":{}},"credsStore":"wincred"}"#;
        fs::write(&config, kept).unwrap();
        // Another's: this hideCore has none.
        forget_keeper(&computer.docker, &computer.bundled).unwrap();
        assert_eq!(computer.config(), kept);
        fs::create_dir_all(computer.bundled.join("bin")).unwrap();
        fs::write(keeper(&computer.bundled), "").unwrap();
        forget_keeper(&computer.docker, &computer.bundled).unwrap();
        assert_eq!(computer.config().trim(), "{}");
    }

    #[test]
    fn what_was_told_is_taken_back() {
        let computer = computer();
        forget(&computer.docker).unwrap();
        assert!(!computer.docker.exists());
        assert_eq!(computer.offer(), ["docker-compose", "docker-buildx"]);
        // Also once its program is gone.
        fs::remove_dir_all(&computer.bundled).unwrap();
        forget(&computer.docker).unwrap();
        assert!(!computer.config().contains(EXTRA));
    }
}
