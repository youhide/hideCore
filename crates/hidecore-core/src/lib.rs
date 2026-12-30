//! The heart of hideCore that every other crate shares.
//!
//! - [`config`]: `config.toml`, with every default in one place.
//! - [`paths`]: where hideCore keeps its configuration, data and sockets.
//! - [`model`]: the engine and its environments as clients see them.
//! - [`protocol`]: the frames and messages between clients and the daemon.
//! - [`guest`]: the messages between the daemon and the agent in the guest.
//! - [`licenses`]: what a package carries from others.
//!
//! No platform code and no I/O beyond reading a file: whatever needs a VM, a
//! socket or a system call lives in `hidecore-platform` or the daemon.

pub mod asks;
pub mod autostart;
pub mod boxed;
pub mod builder;
pub mod cgroups;
pub mod computer;
pub mod config;
pub mod costs;
pub mod data;
pub mod desktop;
pub mod disk;
pub mod domains;
pub mod drives;
pub mod files;
pub mod guest;
pub mod kubernetes;
pub mod kvm;
pub mod licenses;
pub mod login;
pub mod machine;
pub mod model;
pub mod open_files;
pub mod paths;
pub mod peers;
pub mod protocol;
pub mod qemu;
pub mod room;
#[cfg(target_os = "linux")]
pub mod service;
pub mod shared;
pub mod subids;
pub mod usb;
pub mod volumes;
pub mod wsl;

pub use config::Config;
pub use model::{EngineState, Environment, EnvironmentKind, Status, VmUsage};
pub use paths::Paths;
