//! The connection between two of the user's computers, and how they are paired
//! (ADR 0045). There is nothing here about what goes through it, and nothing that
//! the user sees.
//!
//! - [`key`]: what a computer is known by.
//! - [`tls`]: TLS 1.3 with both keys, and nothing older or looser.
//! - [`pairing`]: the six digits that both show, and what they are made of.
//! - [`page`]: when a stranger may ask to be paired, and how often.
//! - [`door`]: what listens: who is let in, how many at once and from where.
//! - [`pairs`]: who is known, as it stands on the disk.
//!
//! A computer has either part or both: the **builder** is called, and the **sender** calls.

pub mod door;
pub mod key;
pub mod page;
pub mod pairing;
pub mod pairs;
pub mod tls;

pub use key::{Key, PublicKey};

/// What went wrong between two computers.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the connection ended: {0}")]
    Io(#[from] std::io::Error),
    #[error("the other computer took too long")]
    TooLong,
    /// It saw this computer's number, and then left or showed one that it was not bound to. Who
    /// stands in between and has the wrong digits does just that. So it counts as a try, the user is
    /// told, and nothing tries again by itself.
    #[error("the other computer broke off after it knew the digits: somebody may be in between")]
    BrokeOff,
    /// The page is closed, or somebody else is asking.
    #[error("nobody can be paired now")]
    NotNow,
    #[error("the other computer said that the digits differ")]
    TheySaidNo,
    #[error("the digits differ")]
    WeSaidNo,
    #[error("the other computer sent what is not expected here")]
    Unexpected,
}

impl From<tokio::time::error::Elapsed> for Error {
    fn from(_: tokio::time::error::Elapsed) -> Self {
        Self::TooLong
    }
}
