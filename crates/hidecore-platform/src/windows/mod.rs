//! What Windows alone has: named pipes, sockets into a VM, and the few other calls that Rust's library
//! and tokio do not make.
//!
//! Allowed `unsafe`, as `macos` and the guest's `sys.rs` are: every call here is C.
//! Nothing of it leaves the folder: what others see is safe.

#![allow(unsafe_code)]

mod handle;
pub mod pipe;
mod process;
mod user;
pub mod vsock;

pub use process::{hold_alone, write_errors_to};
