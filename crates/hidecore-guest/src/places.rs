//! Finds the files of a volume, an image or a container (ADR 0020): a volume where
//! Docker says it is, an image as a view of its layers that containerd, which Docker
//! keeps them in, holds for as long as it is looked at, and a container as its own
//! processes see it, or as its layers have it while none runs.

use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use bollard::Docker;
use bollard::models::ContainerInspectResponse;
use bollard::query_parameters::{InspectContainerOptions, InspectImageOptions};
use hidecore_core::files::Place;
use rustix::fs::{AtFlags, Mode, OFlags, ResolveFlags, StatxFlags, openat, openat2, statx};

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
}

/// A place that is open. [`Self::close`] gives back what holds it.
pub struct Opened {
    pub tree: Tree,
    view: Option<View>,
}

impl Engine {
    pub async fn open(&self, place: &Place) -> io::Result<Opened> {
        let docker = Docker::connect_with_unix(
            &self.docker.to_string_lossy(),
            60,
            bollard::API_DEFAULT_VERSION,
        )
        .map_err(io::Error::other)?;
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
        }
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
fn refused(error: bollard::errors::Error) -> io::Error {
    match error {
        bollard::errors::Error::DockerResponseServerError { message, .. } => {
            io::Error::other(message)
        }
        error => io::Error::other(error),
    }
}
