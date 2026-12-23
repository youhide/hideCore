//! Docker's own command line, for what its API alone does not do: Compose, and the
//! registries the user is logged in to.

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use hidecore_core::paths::{Paths, docker_host};

use crate::terminal;

/// `docker`, for the engine behind `socket`. The user's own comes before the one hideCore
/// links in its folder, which an app that no terminal started would not find.
pub fn docker(socket: &Path) -> Command {
    let path = env::var_os("PATH").unwrap_or_default();
    let path = match own_folder() {
        Some(folder) => with_folder(&path, &folder),
        None => path,
    };
    let name = format!("docker{}", env::consts::EXE_SUFFIX);
    // The system may look for it on this program's own `PATH`.
    let program = env::split_paths(&path)
        .map(|folder| folder.join(&name))
        .find(|program| program.is_file());
    let mut command = Command::new(program.unwrap_or_else(|| name.into()));
    command
        .arg("--host")
        .arg(docker_host(socket))
        .env("PATH", path);
    // Those are about an engine that is reached another way.
    for name in ["DOCKER_HOST", "DOCKER_CONTEXT", "DOCKER_TLS_VERIFY"] {
        command.env_remove(name);
    }
    // Who starts it in a job says so again, with flags that take the place of these.
    #[cfg(windows)]
    hidecore_platform::windows::without_window(&mut command);
    command
}

/// Where hideCore has its `docker`: linked in its folder, and on Windows in the installed
/// app's.
fn own_folder() -> Option<PathBuf> {
    if cfg!(windows) {
        return in_app(&env::current_exe().ok()?);
    }
    Some(terminal::folder(&Paths::current()?.data_dir))
}

/// As the installer puts them: this program in `bin`, Docker's in `docker\\bin`.
fn in_app(program: &Path) -> Option<PathBuf> {
    let folder = program.parent()?.parent()?.join("docker").join("bin");
    folder.is_dir().then_some(folder)
}

/// A folder where Compose finds no file. It looks for one in the folders above too, so an
/// empty one of our own would not do: in these only the administrator writes.
pub fn bare_folder() -> PathBuf {
    match env::var_os("SystemRoot") {
        Some(windows) if cfg!(windows) => windows.into(),
        _ => Path::new("/").to_owned(),
    }
}

fn with_folder(path: &OsString, folder: &Path) -> OsString {
    let folders = env::split_paths(path).chain([folder.to_path_buf()]);
    env::join_paths(folders).unwrap_or_else(|_| path.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_has_its_own_beside_its_programs() {
        let app = tempfile::tempdir().unwrap();
        let program = app.path().join("bin").join("hidecore-ui");
        assert_eq!(in_app(&program), None);
        let docker = app.path().join("docker").join("bin");
        std::fs::create_dir_all(&docker).unwrap();
        assert_eq!(in_app(&program), Some(docker));
    }

    #[test]
    fn compose_finds_no_file_there_nor_above() {
        let folder = bare_folder();
        assert!(folder.is_dir());
        for folder in folder.ancestors() {
            for name in ["compose.yaml", "compose.yml", "docker-compose.yml"] {
                assert!(!folder.join(name).exists(), "{}", folder.display());
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn it_is_always_for_the_engine_it_was_asked_for() {
        let command = docker(Path::new("/home/me/.hidecore/run/docker.sock"));
        let words: Vec<_> = command.get_args().collect();
        assert_eq!(
            words,
            ["--host", "unix:///home/me/.hidecore/run/docker.sock"]
        );
        let gone = |name: &str| command.get_envs().any(|one| one == (name.as_ref(), None));
        assert!(gone("DOCKER_CONTEXT") && gone("DOCKER_HOST"));
        let path = with_folder(&"/usr/bin:/bin".into(), Path::new("/x/bin"));
        assert_eq!(path, "/usr/bin:/bin:/x/bin");
    }
}
