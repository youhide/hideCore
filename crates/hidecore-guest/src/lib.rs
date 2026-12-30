//! The parts of the agent that also work outside the guest: hideCore's tests
//! run them on Linux, against a real Docker.
#![cfg(target_os = "linux")]

pub mod archive;
pub(crate) mod containerd;
pub mod containers;
pub mod copy;
pub mod files;
pub mod held;
pub mod ids;
pub mod images;
mod layers;
pub mod owners;
pub mod places;
pub mod remove;
pub mod root;
pub mod seal;
pub mod signed;
pub mod snapshots;
pub mod sys;
mod tape;
pub mod users;
pub mod volumes;
