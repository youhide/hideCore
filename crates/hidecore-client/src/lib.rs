//! What hideCore's clients (the CLI and the app) share. Everything here
//! blocks and knows nothing about windows: a client that must not wait calls
//! it from a thread, and [`live`] brings its own.
//!
//! - [`activity`]: what the containers use, while somebody looks;
//! - [`builds`]: what was built and what is being built;
//! - [`config`]: `config.toml`, changed without losing what the user wrote;
//! - [`control`]: the daemon's control API;
//! - [`docker`]: a Docker engine's API;
//! - [`shell`]: a shell in a container, in the user's terminal;
//! - [`terminal`]: hideCore's commands on the `PATH` of the user's terminals;
//! - [`files`]: the files of volumes, images and machines;
//! - [`machines`]: Linux machines, and a program in one;
//! - [`networks`]: making a network, and who is in it;
//! - [`work`]: what takes time, with its progress and its output, until it is stopped;
//! - [`unused`]: what nothing uses, and deleting it;
//! - [`volumes`]: making, duplicating, exporting and importing volumes;
//! - [`live`]: what runs now, kept up to date without keeping the VM awake
//!   (ADR 0018).

pub mod activity;
mod buildkit;
pub mod builds;
mod carry;
pub mod config;
pub mod context;
pub mod control;
pub mod docker;
pub mod files;
pub mod live;
pub mod logs;
pub mod machines;
pub mod migrate;
pub mod model;
pub mod networks;
pub mod shell;
pub mod show;
mod socket;
pub mod ssh;
pub mod terminal;
#[cfg(all(target_os = "linux", feature = "testing"))]
pub mod testing;
pub mod time;
pub mod unused;
pub mod volumes;
pub mod welcome;
pub mod work;
