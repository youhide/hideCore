//! hideCore's own WSL distribution, from Windows' side (ADR 0033, 2 and 3): imported once,
//! given each new base system, and held for as long as the box in it is to run.
//!
//! All of it goes through `wsl.exe`, the one way into WSL that Microsoft supports, and
//! nothing here is Windows' alone: the tests have a `wsl.exe` of their own, on any system.

mod compact;
mod distribution;
mod program;

pub use compact::{forget, note, noted, put_note_aside};
pub use distribution::{Deletion, Distribution, Held, Package};
pub use program::Wsl;
