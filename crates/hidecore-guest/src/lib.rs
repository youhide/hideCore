//! The parts of the agent that also work outside the guest: hideCore's tests
//! run them on Linux, against a real Docker.
#![cfg(target_os = "linux")]

pub mod containers;
pub mod files;
pub mod places;
