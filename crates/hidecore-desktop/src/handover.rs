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

/// What the compositor says to the agent, over the same socket.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connected {
    pub machine: Option<String>,
    /// How many of its programs are connected now.
    pub programs: u32,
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

/// Does not wait: `AGAIN` if the agent has not read what was said before.
pub fn report(to: impl AsFd, what: &Connected) -> Result<()> {
    let text = serde_json::to_vec(what).expect("plain data");
    let flags = SendFlags::NOSIGNAL | SendFlags::DONTWAIT;
    rustix::io::retry_on_intr(|| rustix::net::send(&to, &text, flags))?;
    Ok(())
}

/// What the compositor said. `None`: it has ended.
pub fn heard(from: impl AsFd) -> Result<Option<Connected>> {
    let mut text = [0; LONGEST];
    let flags = RecvFlags::empty();
    let (read, _) = rustix::io::retry_on_intr(|| rustix::net::recv(&from, &mut text, flags))?;
    if read == 0 {
        return Ok(None);
    }
    let what = serde_json::from_slice(&text[..read]);
    what.map(Some).map_err(|_| rustix::io::Errno::PROTO)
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
