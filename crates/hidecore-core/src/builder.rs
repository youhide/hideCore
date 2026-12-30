//! What the daemon and the agent say to each other about the builders for the user's other
//! computers (ADR 0045, 5): for each computer that may build here one of its own, a BuildKit in a
//! box as a Linux machine's, with its own network, files and limits.

use std::fmt;
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

/// Which other computer a builder is for: the beginning of a hash of its key, in hexadecimal digits.
/// Folders are called by it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Whose(String);

/// How many digits it has: 128 bits, which nobody finds a second key for.
const DIGITS: usize = 32;

#[derive(Debug, thiserror::Error)]
#[error("this is no other computer's name: {0:?}")]
pub struct NotOne(String);

impl TryFrom<String> for Whose {
    type Error = NotOne;

    fn try_from(text: String) -> Result<Self, NotOne> {
        let digit = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
        if text.len() == DIGITS && text.bytes().all(digit) {
            Ok(Self(text))
        } else {
            Err(NotOne(text))
        }
    }
}

impl From<Whose> for String {
    fn from(whose: Whose) -> Self {
        whose.0
    }
}

impl fmt::Display for Whose {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        to.write_str(&self.0)
    }
}

/// What a builder may take of the computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// In processors, for all builders together.
    pub processors: u32,
    /// In bytes, for all builders together.
    pub memory: u64,
    /// In bytes, for each: its cache and what it is building.
    pub disk: u64,
}

/// IPv4 addresses that begin with the same bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Network {
    pub address: Ipv4Addr,
    pub bits: u8,
}

impl Network {
    pub const fn new(address: [u8; 4], bits: u8) -> Self {
        let [a, b, c, d] = address;
        Self {
            address: Ipv4Addr::new(a, b, c, d),
            bits,
        }
    }

    pub fn is_sound(&self) -> bool {
        self.bits <= 32
    }
}

impl fmt::Display for Network {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(to, "{}/{}", self.address, self.bits)
    }
}

/// Where a builder's programs may connect to. To the Internet always, and never to hideCore's own networks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reach {
    /// Whether also to private networks, as the user's at home or at work.
    pub private_networks: bool,
    /// What is refused in any case: the computer's own addresses, which only the host knows. And the
    /// networks it is in, if they are not private by their numbers and are not to be reached.
    pub refused: Vec<Network>,
}

/// One of the builders that there are.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Builder {
    pub whose: Whose,
    /// Whether it runs, as it does while it is used and a few minutes longer.
    pub runs: bool,
    /// What it takes of the disk, when somebody last looked.
    pub size: Option<u64>,
    /// Why it was ended the last time, if not for want of work.
    pub trouble: Option<String>,
}

/// What came to be of hideCore's part of it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Builders {
    /// Whether BuildKit is here, in the version that is wanted.
    pub ready: bool,
    pub builders: Vec<Builder>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_only_digits() {
        let read = |text: &str| serde_json::from_str::<Whose>(&format!("{text:?}"));
        let good = "0123456789abcdef".repeat(2);
        assert_eq!(read(&good).unwrap().to_string(), good);
        for bad in [
            "",
            "..",
            &good[1..],
            &format!("{good}0"),
            &good.to_uppercase(),
            &good.replace('0', "/"),
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }
}
