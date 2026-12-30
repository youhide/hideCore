//! What hideCore's clients (the CLI and the app) share. Everything here
//! blocks and knows nothing about windows: a client that must not wait calls
//! it from a thread, and [`live`] brings its own.
//!
//! - [`activity`]: what the containers use, while somebody looks;
//! - [`builds`]: what was built and what is being built;
//! - [`command_line`]: Docker's own command line, for this engine;
//! - [`compose`]: starting a Compose project, and taking all of it away;
//! - [`containers`]: making a container, and making one again with other settings;
//! - [`config`]: `config.toml`, changed without losing what the user wrote;
//! - [`control`]: the daemon's control API;
//! - [`docker`]: a Docker engine's API;
//! - [`remote`]: a Docker on another computer, over `ssh` (ADR 0039);
//! - [`shell`]: a shell in a container, in the user's terminal;
//! - [`terminal`]: hideCore's commands on the `PATH` of the user's terminals;
//! - [`files`]: the files of volumes, images, containers and machines;
//! - [`hidden`]: what a build was given, left out of what it says;
//! - [`images`]: naming, pulling, pushing, saving and loading images;
//! - [`machines`]: Linux machines, and a program in one;
//! - [`logins`]: who keeps the passwords of registries;
//! - [`networks`]: making a network, and who is in it;
//! - [`peers`]: the user's other computers, to build on and to build for (ADR 0045);
//! - [`new_build`]: building a folder, and the cache of all builds;
//! - [`work`]: what takes time, with its progress and its output, until it is stopped;
//! - [`unused`]: what nothing uses, and deleting it;
//! - [`volumes`]: making, duplicating, exporting and importing volumes;
//! - [`live`]: what runs now, kept up to date without keeping the VM awake
//!   (ADR 0018).

pub mod activity;
mod answer;
mod buildkit;
pub mod builds;
mod carry;
pub mod command_line;
pub mod compact;
pub mod compose;
pub mod computers;
pub mod config;
pub mod containers;
pub mod context;
pub mod control;
pub mod docker;
pub mod falls;
pub mod files;
pub mod hidden;
pub mod images;
pub mod kubeconfig;
pub mod kubernetes;
pub mod live;
pub mod logins;
pub mod logs;
pub mod machines;
pub mod migrate;
pub mod model;
pub mod networks;
pub mod new_build;
pub mod peers;
pub mod pods;
pub mod remote;
pub mod shell;
pub mod show;
pub mod ssh;
mod tape;
pub mod terminal;
#[cfg(all(target_os = "linux", feature = "testing"))]
pub mod testing;
pub mod time;
mod unfinished;
pub mod unused;
pub mod usb;
pub mod volume_snapshots;
pub mod volumes;
pub mod welcome;
pub mod work;

pub use answer::shown;
