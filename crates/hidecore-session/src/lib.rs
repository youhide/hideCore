//! Both ends of a program that runs somewhere else, over a stream of
//! [`hidecore_core::machine::Piece`]s: [`attend`] for whoever is at the terminal,
//! and [`Program`] for where it runs.
//!
//! A shell in a machine is attended on the host and runs in the guest. A command
//! of the host's that a machine asks for is attended in the guest and runs on the
//! host, where [`own`] starts it.

mod attend;
#[cfg_attr(windows, path = "own/windows.rs")]
pub mod own;
mod program;

pub use attend::{attend, size, terminal};
pub use program::Program;
#[cfg(unix)]
pub use program::resize;

/// What the two ends have between them.
#[cfg(windows)]
type Stream = hidecore_platform::ipc::BlockingStream;
#[cfg(unix)]
type Stream = std::os::unix::net::UnixStream;
