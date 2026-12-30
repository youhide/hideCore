//! hideCore's platform layer.
//!
//! Today: [`Host`], what the machine is and what hideCore can do on it,
//! with the reason whenever something is missing. From M1 on, this crate
//! also drives the engine host itself (Virtualization.framework on macOS),
//! behind one interface for every platform.
//!
//! Detection gathers facts into a [`Host`]; deciding what those facts allow
//! ([`Host::capabilities`]) is pure, so it is tested for every platform on
//! any machine.

pub mod console;
mod detect;
mod drives;
pub mod files;
pub mod ipc;
pub mod log;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod windows;

use serde::Serialize;

pub use detect::detect;
pub use drives::{Drive, drives};
#[cfg(windows)]
pub use drives::{addresses, space};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Os {
    Macos,
    Linux,
    Windows,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Arch {
    Arm64,
    X86_64,
    Other,
}

/// A release number such as `15.8.3`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Reads the leading `major[.minor[.patch]]` of a version string.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text
            .trim()
            .split(|c: char| !c.is_ascii_digit())
            .take(3)
            .map(str::parse::<u32>);
        let major = parts.next()?.ok()?;
        let minor = parts.next().and_then(Result::ok).unwrap_or(0);
        let patch = parts.next().and_then(Result::ok).unwrap_or(0);
        Some(Self::new(major, minor, patch))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Facts about the machine, as detected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Host {
    pub os: Os,
    /// The operating system's release (macOS's, Windows' build, or the
    /// distribution's on Linux), as the system reports it.
    pub os_version: String,
    /// The hardware's architecture: an Apple silicon Mac is `Arm64` even
    /// when this process runs under Rosetta.
    pub arch: Arch,
    pub cpus: usize,
    /// Physical memory, in bytes.
    pub memory: u64,
    pub mac: Option<MacFacts>,
    pub linux: Option<LinuxFacts>,
    pub windows: Option<WindowsFacts>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct MacFacts {
    /// `kern.hv_support`: the CPU and system can run VMs.
    pub hypervisor: bool,
    /// This process is an x86_64 binary translated by Rosetta.
    pub translated: bool,
    /// Rosetta is installed (needed for amd64 images on Apple silicon).
    pub rosetta_installed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct LinuxFacts {
    /// `/dev/kvm` exists: VMs are possible (not needed for containers).
    pub kvm: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct WindowsFacts {
    /// `wsl.exe` is installed.
    pub wsl: bool,
}

/// Whether something works here, and why not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", content = "reason", rename_all = "snake_case")]
pub enum Support {
    Yes,
    /// Not needed on this machine (amd64 emulation on an Intel Mac).
    NotNeeded(String),
    No(String),
}

impl Support {
    pub fn is_yes(&self) -> bool {
        matches!(self, Self::Yes)
    }
}

/// What hideCore can do on a host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Capabilities {
    /// Running the engine at all: the VM on macOS, WSL2 on Windows, the
    /// native kernel on Linux.
    pub engine: Support,
    /// Running amd64 images at near-native speed on Apple silicon.
    pub rosetta: Support,
}

/// The oldest macOS hideCore supports: the first with Rosetta for Linux VMs
/// (ADR 0009).
pub const MIN_MACOS: Version = Version::new(13, 0, 0);

impl Host {
    pub fn capabilities(&self) -> Capabilities {
        Capabilities {
            engine: self.engine_support(),
            rosetta: self.rosetta_support(),
        }
    }

    fn engine_support(&self) -> Support {
        match self.os {
            Os::Macos => {
                let version = Version::parse(&self.os_version).unwrap_or_default();
                let mac = self.mac.unwrap_or(MacFacts {
                    hypervisor: false,
                    translated: false,
                    rosetta_installed: false,
                });
                if version < MIN_MACOS {
                    Support::No(format!(
                        "hideCore needs macOS {}.0 or later; this Mac runs {}",
                        MIN_MACOS.major, self.os_version
                    ))
                } else if !mac.hypervisor {
                    Support::No(
                        "this Mac cannot run virtual machines (kern.hv_support is 0); \
                         inside a VM, nested virtualization must be on"
                            .into(),
                    )
                } else if mac.translated {
                    Support::No(
                        "hideCore is running as an Intel binary under Rosetta; \
                         install the Apple silicon (or universal) build"
                            .into(),
                    )
                } else {
                    Support::Yes
                }
            }
            Os::Linux => Support::Yes,
            Os::Windows => match self.windows {
                Some(WindowsFacts { wsl: true }) => Support::Yes,
                _ => Support::No("WSL2 is not installed: run `wsl --install`".into()),
            },
            Os::Other => Support::No("this operating system is not supported".into()),
        }
    }

    fn rosetta_support(&self) -> Support {
        match (self.os, self.arch) {
            (Os::Macos, Arch::Arm64) => {
                let installed = self.mac.is_some_and(|mac| mac.rosetta_installed);
                if installed {
                    Support::Yes
                } else {
                    Support::No(
                        "Rosetta is not installed: run `softwareupdate --install-rosetta`".into(),
                    )
                }
            }
            (_, Arch::X86_64) => Support::NotNeeded("amd64 images run natively".into()),
            (Os::Macos, Arch::Other) => Support::No("unknown Mac architecture".into()),
            _ => Support::No("Rosetta exists only on Apple silicon Macs".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mac(version: &str, arch: Arch, facts: MacFacts) -> Host {
        Host {
            os: Os::Macos,
            os_version: version.into(),
            arch,
            cpus: 10,
            memory: 32 << 30,
            mac: Some(facts),
            linux: None,
            windows: None,
        }
    }

    const GOOD_MAC: MacFacts = MacFacts {
        hypervisor: true,
        translated: false,
        rosetta_installed: true,
    };

    #[test]
    fn versions() {
        assert_eq!(Version::parse("15.8.3"), Some(Version::new(15, 8, 3)));
        assert_eq!(Version::parse("26.1"), Some(Version::new(26, 1, 0)));
        assert_eq!(Version::parse("13"), Some(Version::new(13, 0, 0)));
        assert_eq!(Version::parse("24.04 LTS"), Some(Version::new(24, 4, 0)));
        assert_eq!(Version::parse("rolling"), None);
        assert!(Version::new(12, 7, 6) < MIN_MACOS);
        assert_eq!(Version::new(15, 8, 3).to_string(), "15.8.3");
    }

    #[test]
    fn an_apple_silicon_mac_has_everything() {
        let caps = mac("26.2", Arch::Arm64, GOOD_MAC).capabilities();
        assert_eq!(caps.engine, Support::Yes);
        assert_eq!(caps.rosetta, Support::Yes);
    }

    #[test]
    fn an_intel_mac_runs_the_engine_and_needs_no_rosetta() {
        let caps = mac(
            "15.8.3",
            Arch::X86_64,
            MacFacts {
                rosetta_installed: false,
                ..GOOD_MAC
            },
        )
        .capabilities();
        assert_eq!(caps.engine, Support::Yes);
        assert!(matches!(caps.rosetta, Support::NotNeeded(_)));
    }

    #[test]
    fn old_macos_is_refused() {
        let caps = mac("12.7.6", Arch::Arm64, GOOD_MAC).capabilities();
        assert!(matches!(caps.engine, Support::No(reason) if reason.contains("13.0")));
    }

    #[test]
    fn no_hypervisor_and_translation_are_explained() {
        let no_hv = MacFacts {
            hypervisor: false,
            ..GOOD_MAC
        };
        let translated = MacFacts {
            translated: true,
            ..GOOD_MAC
        };
        assert!(
            matches!(mac("15.0", Arch::Arm64, no_hv).capabilities().engine, Support::No(r) if r.contains("hv_support"))
        );
        assert!(
            matches!(mac("15.0", Arch::Arm64, translated).capabilities().engine, Support::No(r) if r.contains("Rosetta"))
        );
    }

    #[test]
    fn missing_rosetta_says_how_to_install_it() {
        let facts = MacFacts {
            rosetta_installed: false,
            ..GOOD_MAC
        };
        let caps = mac("15.0", Arch::Arm64, facts).capabilities();
        assert!(matches!(caps.rosetta, Support::No(r) if r.contains("--install-rosetta")));
    }

    #[test]
    fn windows_needs_wsl() {
        let mut host = Host {
            os: Os::Windows,
            os_version: "11 (26100)".into(),
            arch: Arch::X86_64,
            cpus: 8,
            memory: 16 << 30,
            mac: None,
            linux: None,
            windows: Some(WindowsFacts { wsl: false }),
        };
        assert!(
            matches!(host.capabilities().engine, Support::No(r) if r.contains("wsl --install"))
        );
        host.windows = Some(WindowsFacts { wsl: true });
        assert_eq!(host.capabilities().engine, Support::Yes);
    }

    #[test]
    fn linux_runs_natively() {
        let host = Host {
            os: Os::Linux,
            os_version: "24.04".into(),
            arch: Arch::Arm64,
            cpus: 8,
            memory: 16 << 30,
            mac: None,
            linux: Some(LinuxFacts { kvm: false }),
            windows: None,
        };
        let caps = host.capabilities();
        assert_eq!(caps.engine, Support::Yes);
        assert!(matches!(caps.rosetta, Support::No(_)));
    }

    #[test]
    fn this_machine_is_detected() {
        let host = detect();
        assert!(host.cpus > 0);
        assert!(host.memory > 0);
        assert_eq!(host.mac.is_some(), cfg!(target_os = "macos"));
        assert_eq!(host.linux.is_some(), cfg!(target_os = "linux"));
        assert_eq!(host.windows.is_some(), cfg!(windows));
        // The JSON shape benchmarks record.
        let json = serde_json::to_value(host.capabilities()).unwrap();
        assert!(json["engine"]["status"].is_string());
    }
}
