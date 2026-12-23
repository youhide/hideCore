//! Docker's own command line, for what its API alone does not do: Compose, and the
//! registries the user is logged in to.

use std::env;
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

use hidecore_core::paths::Paths;

use crate::terminal;

/// `docker`, for the engine behind `socket`. The user's own comes before the one hideCore
/// links in its folder, which an app that no terminal started would not find.
pub fn docker(socket: &Path) -> Command {
    let path = env::var_os("PATH").unwrap_or_default();
    let path = match Paths::current() {
        Some(paths) => with_folder(&path, &terminal::folder(&paths.data_dir)),
        None => path,
    };
    let name = format!("docker{}", env::consts::EXE_SUFFIX);
    // The system may look for it on this program's own `PATH`.
    let program = env::split_paths(&path)
        .map(|folder| folder.join(&name))
        .find(|program| program.is_file());
    let mut command = Command::new(program.unwrap_or_else(|| name.into()));
    command.arg("--host").arg(address(socket)).env("PATH", path);
    // Those are about an engine that is reached another way.
    for name in ["DOCKER_HOST", "DOCKER_CONTEXT", "DOCKER_TLS_VERIFY"] {
        command.env_remove(name);
    }
    command
}

fn with_folder(path: &OsString, folder: &Path) -> OsString {
    let folders = env::split_paths(path).chain([folder.to_path_buf()]);
    env::join_paths(folders).unwrap_or_else(|_| path.clone())
}

fn address(socket: &Path) -> OsString {
    if cfg!(windows) {
        let pipe = socket.display().to_string().replace('\\', "/");
        return format!("npipe://{pipe}").into();
    }
    let mut address = OsString::from("unix://");
    address.push(socket);
    address
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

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
