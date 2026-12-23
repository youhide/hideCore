//! The engine host on Windows: a WSL distribution of hideCore's own with the box of
//! [ADR 0028](../../../docs/adr/0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md)
//! in it, as ADR 0033 has it. It is still to be written: until then the daemon answers, and
//! says so to whoever needs the engine.

use std::io;
use std::path::Path;

use hidecore_core::config::Config;
use hidecore_core::model::VmUsage;
use hidecore_core::paths::Paths;
use hidecore_platform::ipc::BlockingStream;

use crate::engine::{Backend, Machine};

/// What a machine is called in the log.
pub const HOST: &str = "engine";

pub struct Host;

impl Host {
    pub fn new(_: &Config, _: &Paths, _: &Path, _memory: u64) -> io::Result<Self> {
        Ok(Self)
    }
}

impl Backend for Host {
    type Machine = Never;

    fn boot(&self) -> io::Result<Never> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "hideCore has no engine for Windows yet",
        ))
    }
}

pub enum Never {}

impl Machine for Never {
    fn connect(&self, _: u32) -> io::Result<BlockingStream> {
        match *self {}
    }

    fn running(&self) -> bool {
        match *self {}
    }

    fn kill(&self) -> io::Result<()> {
        match *self {}
    }

    fn pause(&self) -> io::Result<()> {
        match *self {}
    }

    fn resume(&self) -> io::Result<()> {
        match *self {}
    }

    fn usage(&self) -> Option<VmUsage> {
        match *self {}
    }
}
