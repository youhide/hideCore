//! What the VM's memory and processors go to (ADR 0026), read from the kernel.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use hidecore_core::costs::{Cost, Inside, held};

use crate::{environment, init, kubernetes, machine};

/// Looks once. The numbers are read one after the other, so they are not of the
/// very same moment.
pub fn look() -> io::Result<Inside> {
    let memory = fs::read_to_string("/proc/meminfo")?;
    let kib = |name: &str| in_kib(&memory, name);
    let docker = Path::new(environment::CGROUPS).join("docker");
    let all = cost(&docker).unwrap_or_default();
    // Docker makes the first for the containers, and Kubernetes the second for those of pods.
    let containers = together(["docker", "kubepods"].map(|name| docker.join(name)));
    let kubernetes = together(kubernetes::cgroups());
    let mut machines = BTreeMap::new();
    for entry in fs::read_dir(machine::CGROUPS)
        .into_iter()
        .flatten()
        .flatten()
    {
        if let (Ok(name), Some(cost)) = (entry.file_name().into_string(), cost(&entry.path())) {
            machines.insert(name, cost);
        }
    }
    let total = kib("MemTotal");
    // Files that are only in memory are among the cached ones.
    let mut cache =
        (kib("Cached") + kib("Buffers") + kib("SReclaimable")).saturating_sub(kib("Shmem"));
    let mut free = kib("MemFree");
    if init::boxed() {
        // The computer's memory is not the box's: what others use of it is
        // free to the box, or is not, and none of it is here.
        let whole = Path::new("/sys/fs/cgroup");
        let current = fs::read_to_string(whole.join("memory.current"))?;
        let current: u64 = current.trim().parse().map_err(io::Error::other)?;
        let mine = cost(whole).unwrap_or_default().memory;
        cache = current.saturating_sub(mine);
        free = total.saturating_sub(current);
    }
    Ok(Inside {
        total,
        free,
        cache,
        containers,
        engine: Cost {
            memory: (all.memory).saturating_sub(containers.memory + kubernetes.memory),
            cpu: all.cpu.saturating_sub(containers.cpu + kubernetes.cpu),
        },
        kubernetes,
        machines,
    })
}

/// What cgroups that are beside each other cost, those that are there.
fn together<const N: usize>(cgroups: [PathBuf; N]) -> Cost {
    let costs = cgroups.iter().filter_map(|cgroup| cost(cgroup));
    costs.fold(Cost::default(), |all, one| Cost {
        memory: all.memory + one.memory,
        cpu: all.cpu + one.cpu,
    })
}

/// What a cgroup costs with all below it. `None` without one, or if it has only
/// just gone.
fn cost(cgroup: &Path) -> Option<Cost> {
    let read = |file| fs::read_to_string(cgroup.join(file)).ok();
    let current = read("memory.current")?.trim().parse().ok()?;
    let (memory, cpu) = (read("memory.stat")?, read("cpu.stat")?);
    Some(Cost {
        memory: held(current, |name| field(&memory, name)),
        cpu: field(&cpu, "usage_usec")? * 1000,
    })
}

/// A line `name value`.
fn field(text: &str, name: &str) -> Option<u64> {
    let mut lines = text.lines().filter_map(|line| line.split_once(' '));
    lines.find(|(one, _)| *one == name)?.1.trim().parse().ok()
}

/// A line `name:   value kB`, in bytes.
fn in_kib(text: &str, name: &str) -> u64 {
    let mut lines = text.lines().filter_map(|line| line.split_once(':'));
    let value = lines.find(|(one, _)| *one == name).map(|(_, value)| value);
    let value = value.and_then(|value| value.trim().trim_end_matches(" kB").parse::<u64>().ok());
    value.unwrap_or(0) * 1024
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kernels_files() {
        let memory = "MemTotal:        4037480 kB\nMemFree:          12 kB\nHugePages_Total:   7\n";
        assert_eq!(in_kib(memory, "MemFree"), 12 * 1024);
        assert_eq!(in_kib(memory, "Mem"), 0);
        let stat = "anon 5\nanon_thp 9\nfile 6\n";
        assert_eq!((field(stat, "anon"), field(stat, "fil")), (Some(5), None));
    }
}
