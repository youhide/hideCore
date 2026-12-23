//! How the app reads the files of volumes, images, containers and Linux machines (ADR 0020).
//!
//! The app sends [`ClientMessage::Files`](crate::protocol::ClientMessage) with
//! a [`Place`] to the daemon, which passes on what follows between it and the
//! guest's agent. The agent begins with [`FileReply::Opened`], or an error.
//! Then each [`FileRequest`] gets its replies, one request after the other.
//!
//! In both ways come frames: a kind, a big-endian `u32`, and that many bytes,
//! which are a message in JSON or a piece of a file as it is.

use std::io::{self, Read, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// What to look into.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Place {
    Volume {
        name: String,
    },
    /// By any name or ID Docker takes.
    Image {
        name: String,
    },
    /// Its own files, and not what is mounted in it. It need not run.
    Container {
        id: String,
    },
    /// A Linux machine, whether it runs or not.
    Machine {
        name: String,
    },
}

/// The name of a file. Linux takes any bytes; nearly all are text.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Name {
    Text(String),
    Bytes(Vec<u8>),
}

impl Name {
    pub fn new(bytes: &[u8]) -> Self {
        match std::str::from_utf8(bytes) {
            Ok(text) => Self::Text(text.to_owned()),
            Err(_) => Self::Bytes(bytes.to_vec()),
        }
    }

    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Text(text) => text.as_bytes(),
            Self::Bytes(bytes) => bytes,
        }
    }

    /// Whether it names something in a folder, and nothing else.
    pub fn is_plain(&self) -> bool {
        let bytes = self.bytes();
        !matches!(bytes, b"" | b"." | b"..") && !bytes.iter().any(|byte| matches!(byte, b'/' | 0))
    }
}

impl std::fmt::Display for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&String::from_utf8_lossy(self.bytes()))
    }
}

/// From the root of the place, the name of each folder on the way.
pub type FilePath = Vec<Name>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    Folder,
    File,
    Link,
    /// A FIFO, a socket or a device.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub name: Name,
    pub kind: FileKind,
    /// Bytes, of a file.
    pub size: u64,
    /// The permission bits.
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    /// Seconds since the Unix epoch.
    pub modified: i64,
    /// Of a symlink, where it points as it is written, and what is there:
    /// `None` when there is nothing, or it is out of the place.
    pub link: Option<Link>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub to: Name,
    pub leads_to: Option<FileKind>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FileRequest {
    /// [`FileReply::Entries`], as many as it takes, then [`FileReply::Done`].
    List { path: FilePath },
    /// [`FileReply::Item`] and the first `limit` bytes of a file, then
    /// [`FileReply::Done`].
    Read { path: FilePath, limit: u64 },
    /// A file, or a folder with all it holds: for each, a
    /// [`FileReply::Item`], after its folder's, and the bytes of a file; then
    /// [`FileReply::Done`].
    Copy { path: FilePath },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FileReply {
    Opened,
    Entries {
        entries: Vec<Entry>,
    },
    /// `path` starts at what was asked for, which is the empty one.
    Item {
        path: FilePath,
        entry: Entry,
    },
    /// Something that cannot be copied, and why.
    LeftOut {
        path: FilePath,
        why: String,
    },
    Done,
    Error {
        message: String,
    },
}

/// The most bytes of a file in one frame.
pub const PIECE: usize = 64 * 1024;
/// The most bytes of any frame: a listing comes in pieces too.
const MOST: usize = 4 * 1024 * 1024;

const MESSAGE: u8 = 0;
const DATA: u8 = 1;

#[derive(Debug, PartialEq, Eq)]
pub enum FileFrame<T> {
    Message(T),
    Data(Vec<u8>),
}

pub fn write_message<T: Serialize>(out: &mut impl Write, message: &T) -> io::Result<()> {
    write_frame(out, MESSAGE, &serde_json::to_vec(message)?)
}

pub fn write_data(out: &mut impl Write, data: &[u8]) -> io::Result<()> {
    write_frame(out, DATA, data)
}

fn write_frame(out: &mut impl Write, kind: u8, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() > MOST {
        return Err(io::Error::other("a frame that is too large"));
    }
    let [a, b, c, d] = (bytes.len() as u32).to_be_bytes();
    out.write_all(&[kind, a, b, c, d])?;
    out.write_all(bytes)
}

/// The next frame. `None` when the other end is gone, between two frames.
pub fn read_frame<T: DeserializeOwned>(input: &mut impl Read) -> io::Result<Option<FileFrame<T>>> {
    let mut kind = [0];
    if input.read(&mut kind)? == 0 {
        return Ok(None);
    }
    let mut length = [0; 4];
    input.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MOST {
        return Err(io::Error::other("a frame that is too large"));
    }
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes)?;
    match kind[0] {
        MESSAGE => Ok(Some(FileFrame::Message(serde_json::from_slice(&bytes)?))),
        DATA => Ok(Some(FileFrame::Data(bytes))),
        kind => Err(io::Error::other(format!("an unknown frame, {kind}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        let request = FileRequest::Read {
            path: vec![Name::new(b"etc"), Name::new(b"caf\xe9")],
            limit: 10,
        };
        let mut sent = Vec::new();
        write_message(&mut sent, &request).unwrap();
        write_data(&mut sent, b"\0\xff").unwrap();
        let mut input = &sent[..];
        let mut next = || read_frame::<FileRequest>(&mut input).unwrap();
        assert_eq!(next(), Some(FileFrame::Message(request)));
        assert_eq!(next(), Some(FileFrame::Data(vec![0, 0xff])));
        assert_eq!(next(), None);
        // Cut short is not an end.
        assert!(read_frame::<FileRequest>(&mut &sent[..9]).is_err());
        assert!(read_frame::<FileRequest>(&mut &[DATA, 0xff, 0, 0, 0][..]).is_err());
    }

    #[test]
    fn names_on_the_wire() {
        let json = |name: &Name| serde_json::to_string(name).unwrap();
        assert_eq!(json(&Name::new("ação".as_bytes())), "\"ação\"");
        assert_eq!(json(&Name::new(b"\xe9")), "[233]");
        assert_eq!(Name::new(b"caf\xe9").to_string(), "caf\u{fffd}");
        for name in [&b""[..], b".", b"..", b"a/b", b"a\0"] {
            assert!(!Name::new(name).is_plain(), "{name:?}");
        }
        assert!(Name::new(b"...").is_plain());
    }
}
