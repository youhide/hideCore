//! Kubernetes, turned on and off (ADR 0038).

use std::io;
use std::path::{Path, PathBuf};

use hidecore_core::kubernetes::{Kubernetes, Room, State};
use hidecore_core::machine::Progress;
use hidecore_core::paths::Paths;
use hidecore_core::protocol::{ClientMessage, ServerMessage};

use crate::config;
use crate::control::{Client, unexpected};
use crate::show::Size;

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

/// What deleting the cluster does, before it is done.
pub fn before_delete(kubernetes: &Kubernetes, room: Option<Room>) -> String {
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
    format!(
        "This turns Kubernetes off and deletes the cluster: {what}.{} It cannot be undone. Your \
         own images, containers and volumes in Docker stay.",
        pods(kubernetes)
    )
}

/// How it is, in a few words.
pub fn state(kubernetes: &Kubernetes) -> String {
    match &kubernetes.cluster.state {
        State::On => match kubernetes.cluster.pods {
            0 => "on, with no pods of yours".to_owned(),
            1 => "on, with one pod of yours".to_owned(),
            pods => format!("on, with {pods} pods of yours"),
        },
        State::Starting => "starting".to_owned(),
        State::Failed { why } => format!("failed: {why}"),
        State::Off if kubernetes.wanted => "starts with the engine".to_owned(),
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

pub fn look(client: &mut Client) -> io::Result<Kubernetes> {
    match client.ask(&ClientMessage::Status)? {
        ServerMessage::Status(status) => Ok(status.kubernetes),
        _ => Err(unexpected()),
    }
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
    #[cfg(unix)]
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
