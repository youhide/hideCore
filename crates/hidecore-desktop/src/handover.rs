//! What the agent gives the compositor: sockets, over a socket that keeps messages apart
//! (`SOCK_SEQPACKET`), the compositor's standard input.
//!
//! The agent makes the sockets that programs connect to and keeps them. So nobody who connects while
//! no compositor runs is turned away: they wait, and the agent starts one.

use std::io::{IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};

use rustix::io::Result;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Handover {
    /// The stream to the program that shows the windows. It takes the place of the one before.
    Screen,
    /// A socket that listens, for the programs of this machine. `None`: those of containers.
    Programs { machine: Option<String> },
    /// The machine is no more: nobody comes from there.
    Gone { machine: Option<String> },
}

/// Longer than any of them.
const LONGEST: usize = 4096;

pub fn send(to: impl AsFd, what: &Handover, socket: Option<&OwnedFd>) -> Result<()> {
    let text = serde_json::to_vec(what).expect("plain data");
    let mut room = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut beside = SendAncillaryBuffer::new(&mut room);
    let sockets = [socket.map(AsFd::as_fd)];
    if let [Some(socket)] = &sockets {
        beside.push(SendAncillaryMessage::ScmRights(std::slice::from_ref(
            socket,
        )));
    }
    let flags = SendFlags::NOSIGNAL;
    rustix::io::retry_on_intr(|| sendmsg(&to, &[IoSlice::new(&text)], &mut beside, flags))?;
    Ok(())
}

/// `None`: the agent has ended.
pub fn receive(from: impl AsFd) -> Result<Option<(Handover, Option<OwnedFd>)>> {
    let mut text = [0; LONGEST];
    let mut room = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut beside = RecvAncillaryBuffer::new(&mut room);
    let flags = RecvFlags::CMSG_CLOEXEC;
    let read = rustix::io::retry_on_intr(|| {
        recvmsg(&from, &mut [IoSliceMut::new(&mut text)], &mut beside, flags)
    })?;
    let socket = beside.drain().find_map(|message| match message {
        RecvAncillaryMessage::ScmRights(mut sockets) => sockets.next(),
        _ => None,
    });
    if read.bytes == 0 {
        return Ok(None);
    }
    let what = serde_json::from_slice(&text[..read.bytes]);
    what.map(|what| Some((what, socket)))
        .map_err(|_| rustix::io::Errno::PROTO)
}
