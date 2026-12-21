//! Gathering the facts in [`Host`] from the running system.

use std::path::Path;
use std::process::Command;

use sysinfo::{MemoryRefreshKind, RefreshKind, System};

use crate::{Arch, Host, LinuxFacts, MacFacts, Os, WindowsFacts};

/// Detects the machine this process runs on. Takes a few milliseconds; call
/// it once and keep the result.
pub fn detect() -> Host {
    let os = if cfg!(target_os = "macos") {
        Os::Macos
    } else if cfg!(target_os = "linux") {
        Os::Linux
    } else if cfg!(windows) {
        Os::Windows
    } else {
        Os::Other
    };
    let mac = (os == Os::Macos).then(mac_facts);
    let arch = match std::env::consts::ARCH {
        // An Apple silicon Mac running this as a translated Intel binary is
        // still arm64 hardware.
        _ if mac.is_some_and(|mac| mac.translated) => Arch::Arm64,
        "aarch64" => Arch::Arm64,
        "x86_64" => Arch::X86_64,
        _ => Arch::Other,
    };
    let memory = System::new_with_specifics(
        RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram()),
    )
    .map(|system| system.total_memory())
    .unwrap_or(0);
    Host {
        os,
        os_version: System::os_version().unwrap_or_default(),
        arch,
        cpus: std::thread::available_parallelism().map_or(1, usize::from),
        memory,
        mac,
        linux: (os == Os::Linux).then(|| LinuxFacts {
            kvm: Path::new("/dev/kvm").exists(),
        }),
        windows: (os == Os::Windows).then(|| WindowsFacts {
            wsl: std::env::var_os("SystemRoot")
                .is_some_and(|root| Path::new(&root).join("System32").join("wsl.exe").exists()),
        }),
    }
}

fn mac_facts() -> MacFacts {
    MacFacts {
        hypervisor: sysctl("kern.hv_support"),
        translated: sysctl("sysctl.proc_translated"),
        rosetta_installed: Path::new("/Library/Apple/usr/libexec/oah/libRosettaRuntime").exists(),
    }
}

/// Reads a boolean sysctl. Missing keys (such as `sysctl.proc_translated` on
/// Intel) read as false. The `sysctl` tool keeps this crate free of `unsafe`
/// outside the VM backend.
fn sysctl(name: &str) -> bool {
    Command::new("/usr/sbin/sysctl")
        .args(["-n", name])
        .output()
        .is_ok_and(|output| output.status.success() && output.stdout.trim_ascii() == b"1")
}
