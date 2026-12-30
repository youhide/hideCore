//! The engine host on macOS: a VM on Virtualization.framework (ADR 0004),
//! booted from the guest image (ADR 0011).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use hidecore_client::config::whole_mib;
use hidecore_core::config::Config;
use hidecore_core::guest::{BootConfig, BootShare, ROSETTA_TAG};
use hidecore_core::kvm::Lacks;
use hidecore_core::model::VmUsage;
use hidecore_core::paths::Paths;
use hidecore_platform::ipc::BlockingStream;
use hidecore_platform::macos::{
    Disk, DiskSync, Rosetta, Share, Vm, VmSpec, VmState, usage, vm_process,
};

use crate::engine::{Backend, Machine};

/// What a machine is called in the log.
pub const HOST: &str = "VM";

/// The longest command line the guest's kernel reads (`COMMAND_LINE_SIZE`, the
/// same on x86_64 and arm64).
const COMMAND_LINE_MAX: usize = 2048;

pub struct Host {
    spec: VmSpec,
    data_disk: PathBuf,
}

impl Host {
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
        // Those of machines, whose files can share their blocks (ADR 0037, 2).
        let machines = paths.data_dir.join("machines.img");
        for disk in [&data, &machines] {
            make_disk(disk, config.vm.disk.0)?;
        }

        let mut shares = Vec::new();
        let mut boot = BootConfig {
            trust: config.certificates.from_computer,
            machines_disk: Some("/dev/vdc".to_owned()),
            ..BootConfig::default()
        };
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

        boot.hybrid = config.hybrid_folders(paths, |project| {
            log!("hybrid folders of {project}: not a folder, left out");
        });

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
                // data disk is vdb, flushed with fsync (ADR 0012), and so is
                // the machines' disk, vdc.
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
                    Disk {
                        path: machines,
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

/// Makes a disk as an empty sparse file: it takes only what the guest
/// writes, and the guest formats it when it first needs it. An existing disk only
/// grows, never shrinks, to the configured size.
fn make_disk(path: &PathBuf, size: u64) -> io::Result<()> {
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

impl Backend for Host {
    type Machine = VzMachine;

    /// The VM's disk is a file that grows. Where it cannot, Linux gets an error for what a
    /// program had written long before.
    fn waits_for_room(&self) -> bool {
        true
    }

    fn lacks_kvm(&self) -> Option<Lacks> {
        Some(if cfg!(target_arch = "aarch64") {
            Lacks::Mac
        } else {
            Lacks::Intel
        })
    }

    fn boot(&self, _: &crate::engine::Waits, _: &AtomicBool) -> io::Result<VzMachine> {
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
            console: self.spec.console_log.clone(),
            process: OnceLock::new(),
        })
    }
}

pub struct VzMachine {
    vm: Vm,
    data_disk: PathBuf,
    /// What Linux says, begun anew with each start.
    console: PathBuf,
    /// Its process, once found.
    process: OnceLock<i32>,
}

/// Why the kernel gave up, from its console. The VM counts as running all the same.
fn panicked(console: &str) -> Option<String> {
    let (_, why) = console.split_once("Kernel panic - not syncing: ")?;
    // It may be written still.
    let (why, _) = why.split_once('\n')?;
    let why = why.trim_end();
    Some(format!(
        "Linux did not start: {why}. See `hidecore logs --vm`"
    ))
}

impl Machine for VzMachine {
    fn connect(&self, port: u32) -> io::Result<BlockingStream> {
        self.vm.connect(port).map_err(io::Error::other)
    }

    fn running(&self) -> bool {
        matches!(
            self.vm.state(),
            Ok(VmState::Running | VmState::Paused | VmState::Pausing | VmState::Resuming)
        )
    }

    fn broke(&self) -> Option<String> {
        let console = std::fs::read(&self.console).ok()?;
        panicked(&String::from_utf8_lossy(&console))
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
    fn the_default_size_is_allowed_here() {
        let host = hidecore_platform::detect().memory;
        let (cpus, memory) = hidecore_platform::macos::limits();
        assert!(cpus.contains(&available_cpus()));
        assert!(memory.contains(&default_memory(host)));
    }

    #[test]
    fn a_kernel_that_gives_up_says_why() {
        let console = "VFS: Cannot open root device\r\n\
            Kernel panic - not syncing: VFS: Unable to mount root fs\r\nCPU: 0\r\n";
        let why = "Linux did not start: VFS: Unable to mount root fs. See `hidecore logs --vm`";
        assert_eq!(panicked(console).as_deref(), Some(why));
        assert_eq!(panicked("hidecore-guest: the Docker engine is up\n"), None);
        assert_eq!(panicked("Kernel panic - not syncing: VFS: Una"), None);
    }
}
