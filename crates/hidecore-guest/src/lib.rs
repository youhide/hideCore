//! The parts of the agent that also work outside the guest: hideCore's tests
//! run them on Linux, against a real Docker.
#![cfg(target_os = "linux")]

pub mod archive;
pub(crate) mod containerd;
pub mod containers;
pub mod copy;
pub mod files;
pub mod images;
pub mod places;
pub mod root;
pub mod signed;
pub mod users;
