//! Finds the files of a volume, an image or a container (ADR 0020): a volume where
//! Docker says it is, an image as a view of its layers that containerd, which Docker
//! keeps them in, holds for as long as it is looked at, and a container as its own
//! processes see it, or as its layers have it while none runs. And those of a Linux
//! machine, in its folder.

use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use bollard::Docker;
use bollard::models::ContainerInspectResponse;
use bollard::query_parameters::{InspectContainerOptions, InspectImageOptions};
use hidecore_core::files::Place;
use hidecore_core::machine::check_name;
use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, ResolveFlags, StatxFlags, open, openat, openat2, statx,
    unlinkat,
};
use rustix::io::Errno;

use crate::containerd::{Containerd, View, chain, mounts_of, root_of};
use crate::files::Tree;

/// containerd's namespace for what is Docker's.
const NAMESPACE: &str = "moby";

/// The engine whose volumes and images these are.
pub struct Engine {
    pub docker: PathBuf,
    pub containerd: PathBuf,
    /// The root of the system the engine runs in, with its mounts.
    pub root: OwnedFd,
    /// Where a path of the engine's is for this process.
    pub here: fn(&Path) -> PathBuf,
    /// A system with a `tar`, in this process's sight: the base image.
    pub system: PathBuf,
    /// Where volumes are filled before Docker has them: on the disk of Docker's.
    pub filling: PathBuf,
    /// Where the snapshots of volumes are, on that disk too.
    pub snapshots: PathBuf,
}

/// A place that is open. [`Self::close`] gives back what holds it.
pub struct Opened {
    pub tree: Tree,
    view: Option<View>,
}

impl Engine {
    pub async fn open(&self, place: &Place) -> io::Result<Opened> {
        let docker = self.docker()?;
        match place {
            Place::Volume { name } => {
                let tree = self.volume(&docker, name).await?;
                Ok(Opened { tree, view: None })
            }
            Place::Image { name } => self.image(&docker, name).await,
            Place::Container { id } => {
                let tree = self.container(&docker, id).await?;
                Ok(Opened { tree, view: None })
            }
            // `machine` opens those: they are none of Docker's.
            Place::Machine { .. } => Err(io::ErrorKind::Unsupported.into()),
        }
    }

    pub(crate) fn docker(&self) -> io::Result<Docker> {
        Docker::connect_with_unix(
            &self.docker.to_string_lossy(),
            60,
            bollard::API_DEFAULT_VERSION,
        )
        .map_err(io::Error::other)
    }

    /// Whether nothing is at this path for the engine. What cannot be told is there.
    pub fn is_missing(&self, path: &str) -> bool {
        matches!(self.find(Path::new(path)), Err(Errno::NOENT))
    }

    /// Whether what is at this path, or would be made there, is in the engine's own system and
    /// not in a folder of the host's: nothing is mounted on the way. What cannot be told is
    /// the host's.
    pub fn is_its_own(&self, path: &Path) -> bool {
        // Without the last names, until one is there.
        let found = path.ancestors().find_map(|path| match self.find(path) {
            Err(Errno::NOENT) => None,
            found => Some(found),
        });
        let mount = |found: &OwnedFd| {
            statx(found, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
                .map(|status| status.stx_mnt_id)
        };
        let (Some(Ok(found)), Ok(root)) = (found, mount(&self.root)) else {
            return false;
        };
        mount(&found) == Ok(root)
    }

    /// Takes away what somebody made at `path` in the engine's own system with nothing in it,
    /// and the empty folders that it is in, up to `top`.
    pub fn remove_empty(&self, path: &Path, top: &Path) {
        let inside = path.ancestors().take_while(|path| *path != top);
        for path in inside {
            let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
                return;
            };
            let Ok(folder) = self.find(folder) else {
                continue;
            };
            let is_empty_file = statx(&folder, name, AtFlags::SYMLINK_NOFOLLOW, StatxFlags::all())
                .is_ok_and(|status| {
                    FileType::from_raw_mode(status.stx_mode.into()) == FileType::RegularFile
                        && status.stx_size == 0
                });
            let how = match is_empty_file {
                true => AtFlags::empty(),
                false => AtFlags::REMOVEDIR,
            };
            match unlinkat(&folder, name, how) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(_) => return,
            }
        }
    }

    fn find(&self, path: &Path) -> Result<OwnedFd, Errno> {
        openat2(
            &self.root,
            path,
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::IN_ROOT | ResolveFlags::NO_MAGICLINKS,
        )
    }

    async fn volume(&self, docker: &Docker, name: &str) -> io::Result<Tree> {
        let volume = docker.inspect_volume(name).await.map_err(refused)?;
        let path = volume.mountpoint.trim_start_matches('/');
        if path.is_empty() {
            return Err(io::Error::other(format!(
                "its driver, {}, does not say where it is",
                volume.driver
            )));
        }
        let folder = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let root = openat2(
            &self.root,
            path,
            folder,
            Mode::empty(),
            ResolveFlags::IN_ROOT | ResolveFlags::NO_MAGICLINKS,
        )?;
        // What an NFS or tmpfs volume holds is there only while mounted.
        if volume.options.contains_key("device") {
            let mount = |folder: &OwnedFd| {
                statx(folder, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
                    .map(|status| status.stx_mnt_id)
            };
            if mount(&root)? == mount(&openat(&root, "..", folder, Mode::empty())?)? {
                return Err(io::Error::other(
                    "Docker mounts this volume only while a container uses it, and none does",
                ));
            }
        }
        Ok(Tree::closed(root))
    }

    fn store(&self) -> Containerd {
        Containerd {
            socket: self.containerd.clone(),
            namespace: NAMESPACE,
        }
    }

    async fn container(&self, docker: &Docker, id: &str) -> io::Result<Tree> {
        let look = || docker.inspect_container(id, None::<InspectContainerOptions>);
        let container = look().await.map_err(refused)?;
        if let Some(process) = running(&container) {
            // What Docker's engine calls the process is its name in the engine's `/proc`.
            let path = format!("proc/{process}/root");
            let folder = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
            let root = openat(&self.root, path, folder, Mode::empty());
            // It may have ended, and another process have its number.
            if running(&look().await.map_err(refused)?) == Some(process) {
                return Ok(Tree::whole(root?));
            }
        }
        let id = container.id.unwrap_or_default();
        let mounts = mounts_of(&self.store(), snapshotter(docker).await?, &id).await;
        let mounts = mounts.map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => io::Error::other("Docker keeps its files somewhere else"),
            _ => error,
        })?;
        Ok(Tree::whole(root_of(&mounts, self.here)?))
    }

    async fn image(&self, docker: &Docker, name: &str) -> io::Result<Opened> {
        let image = docker
            .inspect_image(name, None::<InspectImageOptions>)
            .await
            .map_err(refused)?;
        let layers = image
            .root_fs
            .and_then(|root| root.layers)
            .unwrap_or_default();
        let Some(last) = chain(&layers) else {
            return Err(io::Error::other(
                "it has no files: it was made from nothing",
            ));
        };
        let view = View::new(self.store(), snapshotter(docker).await?);
        let root = match view.mounts(&last).await {
            Ok(mounts) => root_of(&mounts, self.here),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Err(io::Error::other(
                "Docker has not unpacked it: it may be for another architecture",
            )),
            Err(error) => Err(error),
        };
        match root {
            Ok(root) => Ok(Opened {
                tree: Tree::whole(root),
                view: Some(view),
            }),
            Err(error) => {
                view.remove().await;
                Err(error)
            }
        }
    }
}

/// Opens the files of a Linux machine, as its own `/` has them on the disk. `machines` is
/// the folder with a folder for each. What the machine mounts, such as the host's folders,
/// is not in it.
pub fn machine(machines: &Path, name: &str) -> io::Result<Opened> {
    check_name(name).map_err(io::Error::other)?;
    let root = open(
        machines.join(name).join("root"),
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| match error {
        Errno::NOENT => io::Error::other(format!("there is no machine named {name}")),
        error => error.into(),
    })?;
    Ok(Opened {
        tree: Tree::whole(root),
        view: None,
    })
}

impl Opened {
    pub async fn close(self) {
        // The mount goes first: it uses what the view holds.
        drop(self.tree);
        if let Some(view) = self.view {
            view.remove().await;
        }
    }
}

/// What keeps the layers of Docker's images and containers.
async fn snapshotter(docker: &Docker) -> io::Result<String> {
    let info = docker.info().await.map_err(refused)?;
    Ok(info.driver.unwrap_or_default())
}

/// The first process of a container that runs, paused or not.
fn running(container: &ContainerInspectResponse) -> Option<i64> {
    let state = container.state.as_ref()?;
    state
        .pid
        .filter(|pid| state.running == Some(true) && *pid > 0)
}

/// What Docker said, without what bollard says around it.
pub(crate) fn refused(error: bollard::errors::Error) -> io::Error {
    match error {
        bollard::errors::Error::DockerResponseServerError { message, .. } => {
            io::Error::other(message)
        }
        error => io::Error::other(error),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn only_the_files_of_a_machine_are_opened() {
        let machines = tempfile::tempdir().unwrap();
        fs::create_dir_all(machines.path().join("ubuntu/root/etc")).unwrap();
        fs::create_dir(machines.path().join("odd")).unwrap();
        symlink("/", machines.path().join("odd/root")).unwrap();
        let open = |name: &str| machine(machines.path(), name).map(drop);
        assert!(open("ubuntu").is_ok());
        let gone = open("gone").unwrap_err().to_string();
        assert_eq!(gone, "there is no machine named gone");
        for name in ["", "..", "../ubuntu", "ubuntu/root", "odd"] {
            assert!(open(name).is_err(), "{name}");
        }
    }
}
