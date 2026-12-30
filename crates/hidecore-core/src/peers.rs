//! The user's other computers (ADR 0045), as the app and the command line see them: what they ask the daemon
//! on [`crate::paths::Paths::peers_socket`], one message for each frame of [`crate::protocol`].

use std::net::IpAddr;

use serde::{Deserialize, Serialize};

use crate::machine::Progress;

/// Where a computer that builds for others listens, unless its user says otherwise.
pub const PORT: u16 = 24642;

/// One of the two switches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// "Build for other computers": this one listens.
    ForOthers,
    /// "Build on other computers": this one only calls.
    OnOthers,
}

/// Which paired computer: the beginning of a hash of its key, as [`crate::builder::Whose`]. Two may have
/// the same name, but not this.
pub type Id = crate::builder::Whose;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PeerRequest {
    Hello {
        version: u32,
        client: String,
    },
    /// Answered with [`PeerReply::Now`] at once, and with another at each change, until the client
    /// closes the connection, which carries nothing else from then on.
    Watch,
    /// The same, once.
    Look,
    /// Turns one on, for good. Answered with [`PeerReply::Progress`], as BuildKit may have to be
    /// downloaded, and then with [`PeerReply::Done`] or an error, after which it is off as before.
    TurnOn {
        side: Side,
    },
    /// Closes the port and every connection at once. The pairs stay.
    TurnOff {
        side: Side,
    },
    /// Opens the pairing page, which is there as long as this connection. From then on the daemon
    /// says [`PeerReply::Page`], and the client sends [`PageRequest`].
    Pair {
        side: Side,
    },
    /// It counts at once, for what runs too.
    Remove {
        id: Id,
    },
    /// Whether builds of this computer reach private networks.
    PrivateNetworks {
        id: Id,
        reach: bool,
    },
    /// Another place where one is found that builds for this computer. `None`: only those that it said.
    Address {
        id: Id,
        address: Option<String>,
    },
    /// Where builds go for which nobody says it. `None`: here.
    BuildsGo {
        to: Option<Id>,
    },
    /// Throws away what the builders for others keep: one's, or everyone's.
    Empty {
        id: Option<Id>,
    },
    /// A new key for this computer. All pairs are gone with the old one.
    NewKey,
}

/// What the client says on the pairing page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PageRequest {
    /// Calls a computer that builds for others: a name or an address, with or without a port.
    Call { address: String },
    /// Whether the user says that the digits are the same on both.
    Answer { same: bool },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PeerReply {
    Hello { version: u32, server: String },
    Now { now: Now },
    Progress { progress: Progress },
    Page { page: Page },
    Done,
    Error { message: String },
}

/// What is on the pairing page. Each takes the place of the one before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "at", rename_all = "snake_case")]
pub enum Page {
    /// Nobody is there yet. After [`PeerRequest::Pair`], and after a try that failed.
    Waiting {
        /// How long it still stays open.
        seconds: u64,
        /// What this computer is called on the other's page.
        name: String,
        /// Where it can be called, if it builds for others: with the port, the likeliest first.
        addresses: Vec<String>,
        /// Why the last try came to nothing.
        failed: Option<String>,
    },
    /// It calls the other one.
    Calling { address: String },
    /// Six of them. Both users have to say that they are the same.
    Digits { digits: String },
    /// This user said yes, and the other one has not yet.
    WaitingForTheOther { digits: String },
    /// It is on both lists.
    Paired { id: Id, name: String },
    /// The page is closed: after five minutes, or three tries that failed.
    Closed { why: String },
}

/// Everything about it, at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Now {
    pub for_others: ForOthers,
    pub on_others: OnOthers,
    /// Something that the user has to know: that the list of pairs did not count and is empty, or that
    /// this computer is a copy of another and has a new key.
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForOthers {
    pub on: bool,
    /// Why it does not listen, though it is on.
    pub trouble: Option<String>,
    /// Where it listens, with the port.
    pub addresses: Vec<String>,
    pub computers: Vec<Guest>,
}

/// A computer that may build on this one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Guest {
    pub id: Id,
    pub name: String,
    pub private_networks: bool,
    /// Whether a build of it runs just now.
    pub builds: bool,
    /// Where it is connected from.
    pub from: Option<IpAddr>,
    /// Seconds since 1970.
    pub last_here: Option<u64>,
    /// What its builder takes of the disk.
    pub size: Option<u64>,
    /// Why its builder was ended the last time, if not for want of work.
    pub trouble: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnOthers {
    pub on: bool,
    pub trouble: Option<String>,
    /// Where builds go for which nobody says it. `None`: here.
    pub builds_go: Option<Id>,
    pub computers: Vec<Builder>,
}

/// A computer that builds for this one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Builder {
    pub id: Id,
    pub name: String,
    /// What `docker --context` calls it.
    pub context: String,
    pub state: BuilderState,
    /// Where it was found, or is to be looked for: what the user said first.
    pub at: Vec<String>,
    /// Whether the first of `at` is the user's.
    pub address_is_given: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum BuilderState {
    /// Nobody called it since hideCore started, or not for a while.
    Unknown,
    /// It answered the last time.
    Here,
    /// A build goes there just now.
    Building,
    /// It did not answer the last time, and builds run here.
    Away { why: String },
    /// It answered, but does not know this computer any more. They have to be paired again.
    NotPaired,
}
