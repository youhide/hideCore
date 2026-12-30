//! The macOS backend: a Linux VM on Apple's Virtualization.framework
//! (ADR 0004), and the daemon as the app's launch agent (ADR 0013).
//!
//! Allowed `unsafe`, as only the guest's `sys.rs` is besides: every call
//! into Apple's frameworks is an Objective-C message, or C.
//!
//! # Threading
//!
//! A `VZVirtualMachine` must be used on the dispatch queue it was created
//! with, and its completion handlers run there too. [`Vm`] owns one serial
//! queue: every call is sent to it, and the caller waits on a channel outside
//! it, so the queue is never blocked by a caller.

#![allow(unsafe_code)]

pub mod agent;
pub mod computer;
pub mod desktop;
pub mod keychain;
pub mod notifications;
mod trust;
mod usage;
mod vm;
mod window;

pub use trust::trusted;
pub use usage::{Usage, usage, vm_process};
pub use vm::{Disk, DiskSync, Rosetta, Share, Vm, VmSpec, VmState, limits, rosetta};
pub use window::{AppWindow, reduces_motion};
