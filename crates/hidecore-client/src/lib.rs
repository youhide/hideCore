//! What hideCore's clients (the CLI and the app) share. Everything here
//! blocks and knows nothing about windows: a client that must not wait calls
//! it from a thread, and [`live`] brings its own.
//!
//! - [`activity`]: what the containers use, while somebody looks;
//! - [`config`]: `config.toml`, changed without losing what the user wrote;
//! - [`control`]: the daemon's control API;
//! - [`docker`]: a Docker engine's API;
//! - [`live`]: what runs now, kept up to date without keeping the VM awake
//!   (ADR 0018).

pub mod activity;
pub mod config;
pub mod control;
pub mod docker;
pub mod live;
pub mod logs;
pub mod model;
pub mod show;
mod socket;
#[cfg(all(target_os = "linux", feature = "testing"))]
pub mod testing;
pub mod time;
