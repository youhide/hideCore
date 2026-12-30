//! What Windows alone has: named pipes, sockets into a VM, and the few other calls that Rust's library
//! and tokio do not make.
//!
//! Allowed `unsafe`, as `macos` and the guest's `sys.rs` are: every call here is C.
//! Nothing of it leaves the folder: what others see is safe.

#![allow(unsafe_code)]

mod apart;
pub mod console;
mod desktop;
mod handle;
mod job;
pub mod keys;
pub mod pipe;
mod ports;
mod process;
pub mod pseudo;
mod rights;
mod trust;
mod user;
mod version;
mod volume;
pub mod vsock;
pub mod window;
mod zone;

pub use apart::{Child, start_apart};
pub use desktop::{Changes, Taskbar, reduces_motion};
pub use job::Job;
pub use ports::has_udp;
pub use process::{Waiting, hold_alone, tell_of_environment, without_window, write_errors_to};
pub use rights::{new_file, only_users};
pub use trust::trusted;
pub use user::{environment, is_raised};
pub use version::version_of;
pub use volume::{free_space, identity, keeps_rights, space};
pub use zone::zone;
