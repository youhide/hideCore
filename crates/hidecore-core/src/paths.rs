//! Where hideCore keeps things.
//!
//! | What | Where |
//! |---|---|
//! | Configuration | `~/.config/hidecore/config.toml` |
//! | Data (disks, images, logs) | `~/.hidecore/` |
//! | Sockets | `~/.hidecore/run/` |
//! | On Windows, the disk of images, volumes and machines | `%LOCALAPPDATA%\hideCore\wsl` |
//!
//! The data folder is short on purpose: a Unix socket's path must fit in
//! `sockaddr_un`, 104 bytes on macOS and 108 on Linux, terminator included.
//! On Windows the sockets are named pipes instead, which are in no folder (see
//! [`pipe_name`]).

use std::path::{Path, PathBuf};

/// The longest socket path the platform accepts, in bytes, without the
/// terminating NUL.
pub const MAX_SOCKET_PATH: usize = if cfg!(target_os = "macos") {
    103
} else if cfg!(windows) {
    255
} else {
    107
};

/// How the name of every pipe on this computer begins.
const PIPES: &str = r"\\.\pipe\";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    pub config_file: PathBuf,
    pub data_dir: PathBuf,
    pub run_dir: PathBuf,
    /// Clients talk to the daemon here.
    pub control_socket: PathBuf,
    /// The Docker API, behind the `hidecore` Docker context.
    pub docker_socket: PathBuf,
    /// The Docker API for who only watches, such as the app: it never starts
    /// or resumes the engine, nor keeps it from stopping. Closes at once when
    /// the engine does not run.
    pub docker_watch_socket: PathBuf,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "the socket path {path} is {len} bytes long, more than the {MAX_SOCKET_PATH} the system accepts"
)]
pub struct SocketPathTooLong {
    pub path: PathBuf,
    pub len: usize,
}

impl Paths {
    /// The paths for a user whose home folder is `home`.
    pub fn for_home(home: &Path) -> Self {
        let data_dir = home.join(".hidecore");
        let run_dir = data_dir.join("run");
        // Windows gives no two users a folder of the same name.
        let user = home.file_name().unwrap_or_default().to_string_lossy();
        let socket = |name, pipe| {
            if cfg!(windows) {
                pipe_name(pipe, &user).into()
            } else {
                run_dir.join(name)
            }
        };
        Self {
            config_file: home.join(".config").join("hidecore").join("config.toml"),
            control_socket: socket("hidecore.sock", Pipe::Control),
            docker_socket: socket("docker.sock", Pipe::Docker),
            docker_watch_socket: socket("docker-watch.sock", Pipe::DockerWatch),
            data_dir,
            run_dir,
        }
    }

    /// What the daemon writes down. The console of Linux is next to it.
    pub fn daemon_log(&self) -> PathBuf {
        self.data_dir.join("logs").join("hidecored.log")
    }

    /// The folder with the list of the user's other computers (ADR 0045).
    pub fn peers_dir(&self) -> PathBuf {
        self.data_dir.join("other-computers")
    }

    /// The folder with the sockets for the user's other computers: what pairs them, and the ways to
    /// their builders. No container gets there, whatever it was given of the home folder. On
    /// Linux that takes the folder of a login, which there may not be.
    pub fn peers_run_dir(&self) -> Option<PathBuf> {
        if cfg!(target_os = "linux") {
            let run = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
            run.is_absolute().then(|| run.join("hidecore"))
        } else {
            Some(self.run_dir.join("computers"))
        }
    }

    /// Clients talk to the daemon here about the user's other computers ([`crate::peers`]).
    pub fn peers_socket(&self) -> Option<PathBuf> {
        if cfg!(windows) {
            let control = self.control_socket.to_string_lossy();
            Some(
                control
                    .replacen("hidecore-", "hidecore-computers-", 1)
                    .into(),
            )
        } else {
            Some(self.peers_run_dir()?.join("hidecore.sock"))
        }
    }

    /// The folder with the disk of hideCore's own WSL distribution (ADR 0033). It is not in
    /// the data folder: what is in there may follow the user to another computer.
    #[cfg(windows)]
    pub fn wsl_dir(&self) -> PathBuf {
        let local = std::env::var_os("LOCALAPPDATA");
        let local = local.map_or_else(|| self.expand(r"~\AppData\Local"), PathBuf::from);
        local.join("hideCore").join("wsl")
    }

    /// The paths for the current user, or `None` without a home folder.
    pub fn current() -> Option<Self> {
        std::env::home_dir()
            .filter(|home| home.is_absolute())
            .map(|home| Self::for_home(&home))
    }

    /// Checks that the sockets' paths are short enough to bind.
    pub fn check_sockets(&self) -> Result<(), SocketPathTooLong> {
        for path in [
            &self.control_socket,
            &self.docker_socket,
            &self.docker_watch_socket,
        ] {
            let len = path.as_os_str().len();
            if len > MAX_SOCKET_PATH {
                return Err(SocketPathTooLong {
                    path: path.clone(),
                    len,
                });
            }
        }
        Ok(())
    }

    /// Expands a leading `~` in a configured path to the home folder these
    /// paths belong to.
    pub fn expand(&self, path: &str) -> PathBuf {
        let home = self
            .data_dir
            .parent()
            .expect("the data folder is inside the home folder");
        match path.strip_prefix('~') {
            Some("") => home.to_path_buf(),
            Some(rest) if rest.starts_with('/') || rest.starts_with('\\') => home.join(&rest[1..]),
            _ => PathBuf::from(path),
        }
    }
}

/// The named pipes that stand in for the sockets on Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pipe {
    Control,
    Docker,
    DockerWatch,
}

/// A pipe's full name for `user`, such as `\\.\pipe\hidecore-docker-ana`.
pub fn pipe_name(pipe: Pipe, user: &str) -> String {
    let user: String = user
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    match pipe {
        Pipe::Control => format!("{PIPES}hidecore-{user}"),
        Pipe::Docker => format!("{PIPES}hidecore-docker-{user}"),
        Pipe::DockerWatch => format!("{PIPES}hidecore-watch-{user}"),
    }
}

/// Where one app of the user's finds another on Windows, beside the daemon's own pipe
/// `control`: `\\.\pipe\hidecore-app-ana`. One of another version, or of none, has it quit.
pub fn app_pipe(control: &Path) -> PathBuf {
    let control = control.to_string_lossy();
    control.replacen("hidecore-", "hidecore-app-", 1).into()
}

/// Whether a socket is a named pipe, which is no file and in no folder.
pub fn is_pipe(socket: &Path) -> bool {
    socket.to_string_lossy().starts_with(PIPES)
}

/// A socket as Docker writes it, in a context or in `DOCKER_HOST`:
/// `unix:///Users/ana/.hidecore/run/docker.sock`,
/// `npipe:////./pipe/hidecore-docker-ana`.
pub fn docker_host(socket: &Path) -> String {
    let path = socket.to_string_lossy();
    if is_pipe(socket) {
        format!("npipe://{}", path.replace('\\', "/"))
    } else {
        format!("unix://{path}")
    }
}

/// The socket that [`docker_host`] would write so. `None` for what is not on this
/// computer.
pub fn docker_socket(host: &str) -> Option<PathBuf> {
    if let Some(pipe) = host.strip_prefix("npipe://") {
        return Some(pipe.replace('/', "\\").into());
    }
    host.strip_prefix("unix://").map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout() {
        let paths = Paths::for_home(Path::new("/Users/ana"));
        assert_eq!(
            paths.config_file,
            Path::new("/Users/ana/.config/hidecore/config.toml")
        );
        assert_eq!(paths.data_dir, Path::new("/Users/ana/.hidecore"));
        let sockets = if cfg!(windows) {
            [
                r"\\.\pipe\hidecore-ana",
                r"\\.\pipe\hidecore-docker-ana",
                r"\\.\pipe\hidecore-watch-ana",
            ]
        } else {
            [
                "/Users/ana/.hidecore/run/hidecore.sock",
                "/Users/ana/.hidecore/run/docker.sock",
                "/Users/ana/.hidecore/run/docker-watch.sock",
            ]
        };
        assert_eq!(paths.control_socket, Path::new(sockets[0]));
        assert_eq!(paths.docker_socket, Path::new(sockets[1]));
        assert_eq!(paths.docker_watch_socket, Path::new(sockets[2]));
        assert_eq!(paths.check_sockets(), Ok(()));
    }

    #[test]
    fn a_deep_home_makes_sockets_too_long() {
        let home = format!("/Users/{}", "a".repeat(250));
        let error = Paths::for_home(Path::new(&home))
            .check_sockets()
            .unwrap_err();
        assert!(error.len > MAX_SOCKET_PATH);
    }

    #[test]
    fn expands_the_home() {
        let paths = Paths::for_home(Path::new("/home/ana"));
        assert_eq!(paths.expand("~"), Path::new("/home/ana"));
        assert_eq!(paths.expand("~/code"), Path::new("/home/ana/code"));
        assert_eq!(paths.expand("/srv/data"), Path::new("/srv/data"));
        assert_eq!(paths.expand("~bob/x"), Path::new("~bob/x"));
    }

    #[test]
    fn pipe_names_are_per_user_and_safe() {
        assert_eq!(pipe_name(Pipe::Control, "ana"), r"\\.\pipe\hidecore-ana");
        assert_eq!(
            pipe_name(Pipe::Docker, r"CORP\ana.s"),
            r"\\.\pipe\hidecore-docker-CORP_ana.s"
        );
        assert_eq!(
            app_pipe(Path::new(r"\\.\pipe\hidecore-ana")),
            Path::new(r"\\.\pipe\hidecore-app-ana")
        );
    }

    #[test]
    fn sockets_as_docker_writes_them() {
        for (socket, host) in [
            ("/run/docker.sock", "unix:///run/docker.sock"),
            (
                r"\\.\pipe\hidecore-docker-ana",
                "npipe:////./pipe/hidecore-docker-ana",
            ),
        ] {
            assert_eq!(docker_host(Path::new(socket)), host);
            assert_eq!(docker_socket(host).as_deref(), Some(Path::new(socket)));
        }
        assert_eq!(docker_socket("tcp://192.0.2.1:2375"), None);
        assert_eq!(docker_socket("ssh://ana@server"), None);
    }

    #[test]
    fn the_current_user_has_paths() {
        assert!(Paths::current().is_some());
    }
}
