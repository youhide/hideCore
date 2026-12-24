//! How the app has the guest's agent copy volumes as `tar` has them (ADR 0044).
//!
//! The app sends [`ClientMessage::Volume`](crate::protocol::ClientMessage) with a
//! [`VolumeJob`] to the daemon, which passes on what follows between it and the agent, in
//! the frames of [`crate::files`]. A connection does one job. Whoever closes it before its
//! end gives the job up, and then nothing of it stays.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// The files of a tar go in pieces of this many bytes, or fewer.
pub const PIECE: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VolumeJob {
    /// Hands out what is in a volume: [`VolumeReply::Ready`], its tar as data, and
    /// [`VolumeReply::Done`].
    Read { volume: String, gzip: bool },
    /// Makes a volume of a tar: after [`VolumeReply::Ready`] the app sends that as data, and
    /// [`VolumeRequest::End`]. Then comes [`VolumeReply::Done`], or before all of it an error.
    Make { new: NewVolume, gzip: bool },
    /// Makes a volume with all that is in another: [`VolumeReply::Ready`],
    /// [`VolumeReply::At`] now and then, and [`VolumeReply::Done`].
    Duplicate {
        volume: String,
        new: NewVolume,
        /// Also when files change meanwhile.
        as_it_is: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewVolume {
    pub name: String,
    #[serde(default)]
    pub labels: HashMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VolumeRequest {
    /// That was the whole tar.
    End,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VolumeReply {
    Ready,
    At {
        bytes: u64,
    },
    Done {
        /// What changed while it was read, in the words of `tar`.
        changed: Option<String>,
    },
    Error {
        message: String,
    },
}

/// What a name has to be, for one that is not.
pub const NAMES: &str = "a name has two characters or more: letters without accents, digits, and \
                         after the first also dots, dashes and underscores";

/// Whether Docker takes it, so that it can be part of a request's path.
pub fn is_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() > 1
        && bytes
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_docker_takes() {
        for name in ["data", "shop_db-1.old", "0f"] {
            assert!(is_name(name), "{name}");
        }
        for name in [
            "",
            "a",
            ".hidden",
            "-x",
            "a/b",
            "a b",
            "caf\u{e9}",
            "..",
            "a?x",
        ] {
            assert!(!is_name(name), "{name}");
        }
    }
}
