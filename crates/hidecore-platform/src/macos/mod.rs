//! The macOS backend: a Linux VM on Apple's Virtualization.framework
//! (ADR 0004).
//!
//! Allowed `unsafe`, as only the guest's `sys.rs` is besides: every call
//! into the framework is an Objective-C message.
//!
//! # Threading
//!
//! A `VZVirtualMachine` must be used on the dispatch queue it was created
//! with, and its completion handlers run there too. [`Vm`] owns one serial
//! queue: every call is sent to it, and the caller waits on a channel outside
//! it, so the queue is never blocked by a caller.

#![allow(unsafe_code)]

mod vm;

pub use vm::{Disk, DiskSync, Share, Vm, VmSpec, VmState};
