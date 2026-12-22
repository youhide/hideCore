//! The engine host on macOS: a VM on Virtualization.framework (ADR 0004),
//! booted from the guest image (ADR 0011).

use std::io;
use std::ops::RangeInclusive;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use hidecore_core::config::Config;
use hidecore_core::guest::{BootConfig, BootShare, ROSETTA_TAG};
use hidecore_core::model::VmUsage;
use hidecore_core::paths::Paths;
use hidecore_platform::macos::{
    Disk, DiskSync, Rosetta, Share, Vm, VmSpec, VmState, usage, vm_process,
};

use crate::engine::{Backend, Machine};

/// The longest command line the guest's kernel reads (`COMMAND_LINE_SIZE`, the
/// same on x86_64 and arm64).
const COMMAND_LINE_MAX: usize = 2048;

pub struct VzBackend {
    spec: VmSpec,
    data_disk: PathBuf,
}

impl VzBackend {
    /// The VM for `config`, booting the guest image in `guest` (its `kernel`
    /// and `base.img`) with the data disk in the data folder, made if new.
    pub fn new(config: &Config, paths: &Paths, guest: &Path, host_memory: u64) -> io::Result<Self> {
        if !Vm::is_supported() {
            return Err(io::Error::other(
                "this Mac cannot run virtual machines (Virtualization.framework says no)",
            ));
        }
        for file in ["kernel", "base.img"] {
            if !guest.join(file).is_file() {
                return Err(io::Error::other(format!(
                    "no {file} in {}: build the guest (guest/README.md)",
                    guest.display()
                )));
            }
        }
        let data = paths.data_dir.join("data.img");
        make_data_disk(&data, config.vm.disk.0)?;

        let mut shares = Vec::new();
        let mut boot = BootConfig::default();
        for (index, path) in config.shares.paths.iter().enumerate() {
            // The guest sees the folder at the path as written (`/tmp`);
            // the framework shares what it points to (`/private/tmp`).
            let path = paths.expand(path);
            let host = match path.canonicalize() {
                Ok(host) if host.is_dir() => host,
                _ => {
                    log!("share {}: not a folder, left out", path.display());
                    continue;
                }
            };
            let tag = format!("share{index}");
            boot.shares.push(BootShare {
                tag: tag.clone(),
                path: path.to_string_lossy().into_owned(),
            });
            shares.push(Share {
                tag,
                path: host,
                read_only: false,
            });
        }

        // x86_64 programs through Rosetta where the Mac has it; through QEMU,
        // in the guest, otherwise (ADR 0014).
        boot.rosetta = config.vm.rosetta
            && match hidecore_platform::macos::rosetta() {
                Rosetta::Installed => true,
                Rosetta::NotInstalled => {
                    log!(
                        "Rosetta is not installed, so amd64 images run through QEMU, slower: \
                         softwareupdate --install-rosetta"
                    );
                    false
                }
                Rosetta::NotSupported => false,
            };

        boot.hybrid = hybrid_folders(config, paths);

        let command_line = format!(
            "console=hvc0 loglevel=4 root=/dev/vda rootfstype=erofs ro {}",
            boot.to_kernel_args()
        );
        // The kernel would cut the rest off, silently.
        if command_line.len() >= COMMAND_LINE_MAX {
            return Err(io::Error::other(format!(
                "the shares and hybrid folders in config.toml take {} bytes of the \
                 {COMMAND_LINE_MAX} the VM's kernel can be told at boot: list fewer",
                command_line.len()
            )));
        }

        let cpus = config
            .vm
            .cpus
            .map_or_else(available_cpus, |cpus| cpus as usize);
        let memory = config
            .vm
            .memory
            .map_or_else(|| default_memory(host_memory), |size| whole_mib(size.0));
        fits(cpus, memory, &hidecore_platform::macos::limits())?;
        let logs = paths.data_dir.join("logs");
        std::fs::create_dir_all(&logs)?;
        Ok(Self {
            spec: VmSpec {
                kernel: guest.join("kernel"),
                initramfs: None,
                command_line,
                cpus,
                memory,
                console_log: logs.join("console.log"),
                shares,
                // The base image is vda, read-only, so nothing to flush; the
                // data disk is vdb, flushed with fsync (ADR 0012).
                disks: vec![
                    Disk {
                        path: guest.join("base.img"),
                        read_only: true,
                        sync: DiskSync::None,
                    },
                    Disk {
                        path: data.clone(),
                        read_only: false,
                        sync: DiskSync::Fsync,
                    },
                ],
                network: true,
                rosetta: boot.rosetta.then(|| ROSETTA_TAG.to_owned()),
            },
            data_disk: data,
        })
    }
}

/// The hybrid folders at the paths the guest finds them: symlinks followed,
/// and in the letter case they have.
fn hybrid_folders(config: &Config, paths: &Paths) -> Vec<String> {
    let mut found = Vec::new();
    for (project, folders) in &config.hybrid.projects {
        match paths.expand(project).canonicalize() {
            Ok(project) if project.is_dir() => found.extend(
                folders
                    .iter()
                    .map(|folder| project.join(folder).to_string_lossy().into_owned()),
            ),
            _ => log!("hybrid folders of {project}: not a folder, left out"),
        }
    }
    found
}

/// Makes the data disk as an empty sparse file: it takes only what the guest
/// writes, and the guest formats it on first boot. An existing disk only
/// grows, never shrinks, to the configured size.
fn make_data_disk(path: &PathBuf, size: u64) -> io::Result<()> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    if file.metadata()?.len() < size {
        file.set_len(size)?;
    }
    Ok(())
}

fn available_cpus() -> usize {
    std::thread::available_parallelism().map_or(2, usize::from)
}

/// Half the Mac's memory: a ceiling, not a reservation.
fn default_memory(host: u64) -> u64 {
    whole_mib(host / 2)
}

/// Virtualization.framework wants a multiple of 1 MiB.
fn whole_mib(bytes: u64) -> u64 {
    const MIB: u64 = 1 << 20;
    bytes / MIB * MIB
}

/// Says what is wrong in the user's words, which the framework would not.
fn fits(
    cpus: usize,
    memory: u64,
    (some_cpus, some_memory): &(RangeInclusive<usize>, RangeInclusive<u64>),
) -> io::Result<()> {
    if !some_cpus.contains(&cpus) {
        return Err(io::Error::other(format!(
            "config.toml asks for {cpus} processors, and this Mac lets a VM have {} to {}",
            some_cpus.start(),
            some_cpus.end()
        )));
    }
    if !some_memory.contains(&memory) {
        let mib = |bytes: &u64| bytes >> 20;
        return Err(io::Error::other(format!(
            "config.toml asks for {} MiB of memory, and this Mac lets a VM have {} to {} MiB",
            mib(&memory),
            mib(some_memory.start()),
            mib(some_memory.end())
        )));
    }
    Ok(())
}

impl Backend for VzBackend {
    type Machine = VzMachine;

    fn boot(&self) -> io::Result<VzMachine> {
        let begin = std::time::Instant::now();
        let vm = Vm::new(&self.spec).map_err(io::Error::other)?;
        let configured = begin.elapsed();
        vm.start().map_err(io::Error::other)?;
        vm.wait_for(VmState::Running, Duration::from_secs(10))
            .map_err(io::Error::other)?;
        log!(
            "the VM is configured in {} ms and running {} ms later",
            configured.as_millis(),
            (begin.elapsed() - configured).as_millis()
        );
        Ok(VzMachine {
            vm,
            data_disk: self.data_disk.clone(),
            process: OnceLock::new(),
        })
    }
}

pub struct VzMachine {
    vm: Vm,
    data_disk: PathBuf,
    /// Its process, once found.
    process: OnceLock<i32>,
}

impl Machine for VzMachine {
    fn connect(&self, port: u32) -> io::Result<UnixStream> {
        self.vm.connect(port).map_err(io::Error::other)
    }

    fn running(&self) -> bool {
        matches!(
            self.vm.state(),
            Ok(VmState::Running | VmState::Paused | VmState::Pausing | VmState::Resuming)
        )
    }

    fn kill(&self) -> io::Result<()> {
        self.vm.stop().map_err(io::Error::other)
    }

    fn pause(&self) -> io::Result<()> {
        self.vm.pause().map_err(io::Error::other)
    }

    fn resume(&self) -> io::Result<()> {
        self.vm.resume().map_err(io::Error::other)
    }

    fn usage(&self) -> Option<VmUsage> {
        let process = match self.process.get() {
            Some(process) => *process,
            None => {
                let found = vm_process(&self.data_disk)?;
                *self.process.get_or_init(|| found)
            }
        };
        let usage = usage(process)?;
        Some(VmUsage {
            memory: usage.memory,
            cpu: usage.cpu.as_nanos().try_into().unwrap_or(u64::MAX),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vm_this_mac_does_not_allow_is_named() {
        const GIB: u64 = 1 << 30;
        let limits = (1..=12, 128 << 20..=16 * GIB);
        fits(12, 16 * GIB, &limits).unwrap();
        let error = fits(13, GIB, &limits).unwrap_err().to_string();
        assert!(error.contains("13 processors"), "{error}");
        let error = fits(4, 32 * GIB, &limits).unwrap_err().to_string();
        assert!(error.contains("128 to 16384 MiB"), "{error}");
        assert!(fits(4, whole_mib(1), &limits).is_err());
    }

    #[test]
    fn the_default_size_is_allowed_here() {
        let host = hidecore_platform::detect().memory;
        let limits = hidecore_platform::macos::limits();
        fits(available_cpus(), default_memory(host), &limits).unwrap();
    }
}
