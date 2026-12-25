//! Kubernetes, turned on and off (ADR 0038).

use std::io;
use std::path::{Path, PathBuf};

use hidecore_core::kubernetes::{
    DOWNLOADING, DOWNLOADS, KUBECTL, Kubernetes, MEMORY, NAME, ON_DISK, Room, STARTING, State,
    UNPACKING, VERSION,
};
use hidecore_core::machine::Progress;
use hidecore_core::paths::Paths;
use hidecore_core::protocol::{ClientMessage, ServerMessage};

use crate::config;
use crate::control::{Client, unexpected};
use crate::show::Size;

/// What Kubernetes does not run without, and systemd keeps to itself unless told (ADR 0038, 9).
const CPUSET: &str = "cpuset";

/// What has systemd give it, from the next start of the computer on.
const CPUSET_FILE: &str = "/etc/systemd/system/user@.service.d/hidecore.conf";

/// What keeps the computer's own network bridges as they are when a network policy has the
/// kernel load `br_netfilter`: else it would send what goes over them through the computer's
/// firewall, too. The engine's network has a setting of its own, which stays on. Whoever
/// wants it on here sets it after the module is there, as other Docker engines do.
const BRIDGES_FILE: &str = "/etc/modprobe.d/hidecore.conf";

/// What of hideCore's is on the computer that only root can remove.
pub fn given_by_root() -> Vec<&'static str> {
    let files = [CPUSET_FILE, BRIDGES_FILE].into_iter();
    files
        .filter(|file| cfg!(target_os = "linux") && Path::new(file).exists())
        .collect()
}

/// What has to be done on this computer before its engine can have Kubernetes. Only Linux has
/// that, and once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Allowing {
    /// Root gives what is missing, for which the user is asked for a password. Then hideCore
    /// starts again.
    Password,
    /// It was given since hideCore started.
    Restart,
}

impl Allowing {
    /// `None` where nothing has to be done, by what the engine is [`lacking`]
    /// (hidecore_core::model::Status::lacking).
    pub fn of(lacking: &[String]) -> io::Result<Option<Self>> {
        if !lacking.iter().any(|name| name == CPUSET) {
            return Ok(None);
        }
        #[cfg(target_os = "linux")]
        if hidecore_core::service::Manager::current() == hidecore_core::service::Manager::Systemd {
            return Ok(Some(match is_given() {
                true => Self::Restart,
                false => Self::Password,
            }));
        }
        Err(io::Error::other(
            "Kubernetes has to tell its containers which processors they may use, and hideCore's \
             cgroup has no cpuset controller. Whoever starts hideCore has to give it that one too",
        ))
    }

    /// What is done, before it is.
    pub fn text(self) -> Vec<String> {
        match self {
            Self::Restart => vec![
                "Your services may tell now which processors their containers use, and hideCore \
                 has to start again to do it: containers that run now stop, and those with a \
                 restart policy come back."
                    .to_owned(),
            ],
            Self::Password => vec![
                format!(
                    "Kubernetes has to tell its containers which processors they may use, and \
                     this computer does not let your services do that yet. hideCore can change it \
                     with a file, for the services of everyone on this computer: {CPUSET_FILE}"
                ),
                format!(
                    "Another one keeps the computer's own network bridges as they are, whatever a \
                     cluster does, unless something uses their firewall already: {BRIDGES_FILE}"
                ),
                "It asks for your password, this once. Then hideCore starts again: containers \
                 that run now stop, and those with a restart policy come back."
                    .to_owned(),
            ],
        }
    }
}

/// Whether the user's own systemd has the controller, for whoever starts from now on.
#[cfg(target_os = "linux")]
fn is_given() -> bool {
    let user = rustix::process::getuid().as_raw();
    let place = format!(
        "/sys/fs/cgroup/user.slice/user-{user}.slice/user@{user}.service/cgroup.controllers"
    );
    let has = std::fs::read_to_string(place).unwrap_or_default();
    has.split_whitespace().any(|name| name == CPUSET)
}

/// What Kubernetes is here, for who does not know it yet.
pub const ABOUT: &str = "A cluster of one node on hideCore's Docker, so that an image that you \
                         built can run in a pod at once, without a registry. It is on again \
                         whenever the engine starts, until you turn it off.";

/// What turning it on fetches, before it does. `kept`: there is a cluster already. `kubectl`:
/// the user's terminals have none, and hideCore can fetch it.
pub fn fetches(kept: bool, kubectl: bool) -> Vec<String> {
    let (program, images) = DOWNLOADS;
    let first = if kept {
        "The cluster that is here comes back as it was, with its volumes. Only what is missing \
         is downloaded."
            .to_owned()
    } else {
        format!(
            "Kubernetes itself, k3s {VERSION}: {} from Docker Hub, and about {} more for the pods \
             of its own. Together they take about {} on the disk.",
            Size(program),
            Size(images),
            Size(ON_DISK)
        )
    };
    let size = kubectl_size().filter(|_| kubectl);
    let kubectl = size.map(|size| {
        format!(
            "kubectl, which your terminals do not have: {} from dl.k8s.io.",
            Size(size)
        )
    });
    std::iter::once(first).chain(kubectl).collect()
}

/// The bytes of the `kubectl` for this computer, if there is one.
fn kubectl_size() -> Option<u64> {
    let here = (std::env::consts::OS, std::env::consts::ARCH);
    let mut all = KUBECTL.iter();
    let ours = all.find(|(system, processor, ..)| (*system, *processor) == here)?;
    Some(ours.3)
}

/// What it takes and changes while it is on.
pub fn while_on() -> Vec<String> {
    vec![
        format!(
            "Kubernetes takes about {} of memory for itself, and some of the processor. With \
             nothing of yours in it, it pauses until it is used.",
            Size(MEMORY)
        ),
        format!(
            "Your kubeconfig has a context called {NAME} while it is on. If you have chosen \
             another one there, that stays the chosen one."
        ),
    ]
}

/// Before the first step that the engine tells of: it may have to wake.
pub const PREPARING: &str = "Getting ready";
/// Only on Linux, and only once.
pub const ALLOWING: &str = "Letting the engine have it";
/// Only where terminals have none.
pub const KUBECTL_STEP: &str = "Downloading kubectl";

/// The steps of turning it on.
pub fn steps(allows: bool, kubectl: bool) -> Vec<&'static str> {
    let first = allows.then_some(ALLOWING);
    let last = kubectl.then_some(KUBECTL_STEP);
    let all = [PREPARING, DOWNLOADING, UNPACKING, STARTING];
    first.into_iter().chain(all).chain(last).collect()
}

/// How many pods of the user's stop when it is turned off.
fn pods(kubernetes: &Kubernetes) -> String {
    match kubernetes.cluster.pods {
        0 => String::new(),
        1 => " One pod of yours runs in it, and stops.".to_owned(),
        pods => format!(" {pods} pods of yours run in it, and stop."),
    }
}

/// What turning it off does, before it is done.
pub fn before_off(kubernetes: &Kubernetes) -> String {
    format!(
        "This turns Kubernetes off.{} The cluster and its volumes are kept, for when it is on \
         again.",
        pods(kubernetes)
    )
}

/// The same with the cluster deleted, where [`goes`] says what that means.
pub fn before_delete_too(kubernetes: &Kubernetes) -> String {
    format!(
        "This turns Kubernetes off and deletes the cluster.{}",
        pods(kubernetes)
    )
}

/// What goes with the cluster, and what does not.
pub fn goes(room: Option<Room>) -> String {
    let what = match room {
        None => "everything that was made in it, its volumes with their files, Kubernetes itself \
                 and the images that it brought"
            .to_owned(),
        Some(room) => format!(
            "everything that was made in it and its volumes with their files ({}), Kubernetes \
             itself ({}) and the images that it brought ({})",
            Size(room.cluster),
            Size(room.program),
            Size(room.images)
        ),
    };
    format!("{what}. It cannot be undone. Your own images, containers and volumes in Docker stay.")
}

/// What deleting the cluster does, before it is done.
pub fn before_delete(kubernetes: &Kubernetes, room: Option<Room>) -> String {
    format!(
        "{} With it goes {}",
        before_delete_too(kubernetes),
        goes(room)
    )
}

/// How it is, in a few words.
pub fn state(kubernetes: &Kubernetes) -> String {
    match &kubernetes.cluster.state {
        // In the words for the engine.
        State::On if kubernetes.cluster.paused => "paused until it is used".to_owned(),
        State::On => match kubernetes.cluster.pods {
            0 => "on, with no pods of yours".to_owned(),
            1 => "on, with one pod of yours".to_owned(),
            pods => format!("on, with {pods} pods of yours"),
        },
        State::Starting => "starting".to_owned(),
        State::Failed { why } => format!("failed: {why}"),
        State::Off if kubernetes.wanted => "off until the engine starts".to_owned(),
        State::Off => "off".to_owned(),
    }
}

/// Turns it on and tells how it goes. Ending the connection gives it up: see
/// [`Client::stopper`].
pub fn turn_on(client: &mut Client, tell: impl FnMut(Progress)) -> io::Result<()> {
    client.follow(&ClientMessage::TurnOnKubernetes, tell)
}

pub fn turn_off(client: &mut Client) -> io::Result<()> {
    client.done(&ClientMessage::TurnOffKubernetes)
}

pub fn delete(client: &mut Client) -> io::Result<()> {
    client.done(&ClientMessage::DeleteKubernetes)
}

/// Deletes the pod with this ID. What made it may make another one.
pub fn delete_pod(client: &mut Client, namespace: &str, name: &str, id: &str) -> io::Result<()> {
    client.done(&ClientMessage::DeletePod {
        namespace: namespace.to_owned(),
        name: name.to_owned(),
        id: id.to_owned(),
    })
}

pub fn look(client: &mut Client) -> io::Result<Kubernetes> {
    Ok(client.status()?.kubernetes)
}

/// What the cluster takes on the disk, if there is one.
pub fn room(client: &mut Client) -> io::Result<Option<Room>> {
    match client.ask(&ClientMessage::KubernetesRoom)? {
        ServerMessage::KubernetesRoom { room } => Ok(room),
        _ => Err(unexpected()),
    }
}

/// The cluster alone, for who wants it by a file of its own.
pub fn own_kubeconfig(paths: &Paths) -> PathBuf {
    paths.data_dir.join("kubeconfig")
}

/// What the cluster took on the disk when it was looked at last. The file is there for as long
/// as there is a cluster: the engine need not run to know that.
pub fn room_file(paths: &Paths) -> PathBuf {
    paths.data_dir.join("kubernetes.json")
}

/// Forgets a cluster whose disk is gone: Kubernetes is off, as at first.
pub fn forget(paths: &Paths) -> io::Result<()> {
    remove_file(&room_file(paths))?;
    crate::terminal::withdraw_kubectl(&paths.data_dir)?;
    // One that cannot be read is told of at the next start.
    if config::check(paths).is_ok_and(|(config, _)| config.kubernetes.enabled) {
        config::change(paths, &config::Change::Kubernetes(None)).map_err(io::Error::other)?;
    }
    Ok(())
}

pub fn remove_file(file: &Path) -> io::Result<()> {
    match std::fs::remove_file(file) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}
