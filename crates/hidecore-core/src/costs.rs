//! What the VM's memory and processors go to (ADR 0026), as its own kernel counts
//! it. What the VM costs the host is another number, which only the host has.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::VmUsage;

/// What a container, a machine or the engine costs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cost {
    /// Bytes that it holds: they are free once it ends, and not before.
    pub memory: u64,
    /// Nanoseconds of processor time since it started.
    pub cpu: u64,
}

/// What the VM costs, seen from both sides.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Costs {
    /// What its process uses of the host.
    pub vm: Option<VmUsage>,
    /// `None` while the VM does not run, and when its agent does not answer.
    pub inside: Option<Inside>,
}

/// What the VM's own kernel gave out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inside {
    /// Bytes there are for the kernel to give out.
    pub total: u64,
    /// Bytes that nothing uses now. Something may have before: the host does not
    /// get them back by that.
    pub free: u64,
    /// Bytes with a copy of what is on a disk. The kernel takes them back when
    /// somebody needs them.
    pub cache: u64,
    /// All containers together, those of pods too.
    pub containers: Cost,
    /// What runs the cluster, without its pods.
    #[serde(default)]
    pub kubernetes: Cost,
    /// Docker's engine, with what runs builds.
    pub engine: Cost,
    /// The Linux machines that run, by name.
    pub machines: BTreeMap<String, Cost>,
}

impl Inside {
    /// Bytes that Linux itself holds, with hideCore's agent: what is left when all
    /// the others are counted.
    pub fn linux(&self) -> u64 {
        let machines: u64 = self.machines.values().map(|cost| cost.memory).sum();
        let docker = self.containers.memory + self.engine.memory;
        let others = self.free + self.cache + docker + self.kubernetes.memory;
        self.total.saturating_sub(others + machines)
    }

    /// Bytes that are in use for something.
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.free)
    }
}

/// Bytes that a cgroup holds, of the `current` ones that are charged to it, with
/// `stat` for the numbers of its `memory.stat`, by name. That is its programs' own
/// memory, files that are only in memory, network buffers, and what the kernel
/// keeps for it.
///
/// Copies of what is on a disk are not in it: the kernel takes them back when it
/// needs to, and charges them to whoever happened to read them first.
pub fn held(current: u64, stat: impl Fn(&str) -> Option<u64>) -> u64 {
    let of = |name| stat(name).unwrap_or(0);
    // Files that are only in memory are among the `file` ones.
    let copies = of("file").saturating_sub(of("shmem")) + of("slab_reclaimable");
    current.saturating_sub(copies)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_held_and_what_is_not() {
        let stat = |name: &str| match name {
            "file" => Some(500),
            "shmem" => Some(20),
            "slab_reclaimable" => Some(30),
            _ => None,
        };
        assert_eq!(held(1000, stat), 1000 - (500 - 20) - 30);
        assert_eq!(held(1000, |_| None), 1000);
        // Read one after the other, they need not agree.
        assert_eq!(held(100, stat), 0);
    }

    #[test]
    fn what_is_left_is_linux() {
        let cost = |memory| Cost { memory, cpu: 0 };
        let inside = Inside {
            total: 1000,
            free: 400,
            cache: 200,
            containers: cost(100),
            engine: cost(50),
            kubernetes: cost(30),
            machines: [("a".to_owned(), cost(50)), ("b".to_owned(), cost(20))].into(),
        };
        assert_eq!((inside.linux(), inside.used()), (150, 600));
        // The kernel counts them one after the other: they need not add up.
        let more = Inside {
            free: 900,
            ..inside
        };
        assert_eq!(more.linux(), 0);
    }
}
