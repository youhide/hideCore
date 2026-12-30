//! What a whole computer needs of a computer with Linux (ADR 0050): KVM that the user may open,
//! and QEMU with the firmware of a PC, both the distribution's own.

use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::kvm;

/// QEMU for the one processor that hideOS is there for.
const PROGRAM: &str = "qemu-system-x86_64";

/// Set to anything, whole computers do without KVM. It is far too slow to use, and enough to try
/// what does not depend on that.
pub const EMULATE: &str = "HIDECORE_EMULATE";

/// What a whole computer is started with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Qemu {
    pub program: PathBuf,
    pub firmware: Firmware,
    /// Whether it does without KVM.
    pub emulates: bool,
}

/// UEFI for a PC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Firmware {
    pub code: Image,
    /// What each computer gets a copy of, to keep its firmware's settings in.
    pub settings: Image,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Image {
    #[serde(rename = "filename")]
    pub file: PathBuf,
    /// `raw` or `qcow2`.
    #[serde(default = "raw")]
    pub format: String,
}

fn raw() -> String {
    "raw".to_owned()
}

/// Why this computer can have no whole one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lacks {
    /// It has another processor than hideOS is made for.
    Processor,
    /// There is no KVM.
    Kvm,
    /// There is, and the user may not open it.
    Permission,
    /// The packages with these are not installed.
    Packages(Vec<&'static str>),
}

impl fmt::Display for Lacks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Processor => {
                f.write_str("hideOS is not there for this computer's processor yet.")
            }
            Self::Kvm => f.write_str(
                "hideOS needs KVM, which this computer does not have: turn on virtualization in \
                 the settings of its firmware, where it is called VT-x, AMD-V or SVM.",
            ),
            Self::Permission => f.write_str(
                "hideOS needs /dev/kvm, which you may not open: an administrator can add you to \
                 the group kvm. It counts from your next login.",
            ),
            Self::Packages(names) => {
                let (packages, them) = match names.len() {
                    1 => ("the package", "it"),
                    _ => ("the packages", "them"),
                };
                let names = match names.split_last() {
                    Some((last, [])) => (*last).to_owned(),
                    Some((last, others)) => format!("{} and {last}", others.join(", ")),
                    None => String::new(),
                };
                write!(
                    f,
                    "hideOS needs {packages} {names}: install {them} with this computer's package \
                     manager."
                )
            }
        }
    }
}

/// Whether this QEMU can show its screen to a program: some distributions have that in a package
/// of its own.
fn shows(program: &Path) -> bool {
    let known = Command::new(program).args(["-display", "help"]).output();
    known.is_ok_and(|known| {
        let known = String::from_utf8_lossy(&known.stdout);
        known.lines().any(|line| line.trim() == "dbus")
    })
}

/// Finds what there is, or what is missing. It asks the computer each time: a package may have
/// come meanwhile.
pub fn find() -> Result<Qemu, Lacks> {
    if std::env::consts::ARCH != "x86_64" {
        return Err(Lacks::Processor);
    }
    let emulates = std::env::var_os(EMULATE).is_some();
    if !emulates {
        let opened = std::fs::File::options()
            .read(true)
            .write(true)
            .open(kvm::DEVICE);
        match opened.map_err(|error| error.kind()) {
            Ok(_) => {}
            Err(ErrorKind::PermissionDenied) => return Err(Lacks::Permission),
            Err(_) => return Err(Lacks::Kvm),
        }
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut places = std::env::split_paths(&path).map(|folder| folder.join(PROGRAM));
    let program = places.find(|file| file.is_file());
    let own = std::env::home_dir().map(|home| home.join(".config/qemu/firmware"));
    let folders = own.into_iter().chain([
        PathBuf::from("/etc/qemu/firmware"),
        PathBuf::from("/usr/share/qemu/firmware"),
    ]);
    let firmware = firmware(&folders.collect::<Vec<_>>());
    // Without one, its package is named alone: it brings the other along in most places.
    let shows = program.as_deref().is_none_or(shows);
    match (program, firmware) {
        (Some(program), Some(firmware)) if shows => Ok(Qemu {
            program,
            firmware,
            emulates,
        }),
        (program, firmware) => {
            let about = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
            let (qemu, ovmf, display) = packages(&about);
            let names = [
                program.is_none().then_some(qemu),
                (!shows).then_some(display),
                firmware.is_none().then_some(ovmf),
            ];
            Err(Lacks::Packages(names.into_iter().flatten().collect()))
        }
    }
}

/// What the packages with QEMU, with its firmware and with its way to show a screen are called,
/// by `/etc/os-release`.
fn packages(about: &str) -> (&'static str, &'static str, &'static str) {
    let value = |key: &str| {
        let mut lines = about.lines();
        let found = lines.find_map(|line| line.strip_prefix(key)?.strip_prefix('='));
        found.unwrap_or_default().trim_matches('"').to_owned()
    };
    let is = format!("{} {}", value("ID"), value("ID_LIKE"));
    let is = |name: &str| {
        is.split_whitespace()
            .any(|one| one == name || one.starts_with(&format!("{name}-")))
    };
    if is("debian") || is("ubuntu") {
        ("qemu-system-x86", "ovmf", "qemu-system-modules-opengl")
    } else if is("fedora") || is("rhel") {
        ("qemu-system-x86", "edk2-ovmf", "qemu-ui-dbus")
    } else if is("arch") {
        ("qemu-desktop", "edk2-ovmf", "qemu-ui-dbus")
    } else if is("suse") || is("opensuse") {
        ("qemu-x86", "qemu-ovmf-x86_64", "qemu-ui-dbus")
    } else {
        (
            "QEMU for x86-64",
            "OVMF, its firmware",
            "its display over D-Bus",
        )
    }
}

/// How a distribution describes a firmware that it has for QEMU, as QEMU's `firmware.json` says.
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Described {
    interface_types: Vec<String>,
    mapping: Mapping,
    targets: Vec<Target>,
    #[serde(default)]
    features: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Mapping {
    device: String,
    executable: Option<Image>,
    nvram_template: Option<Image>,
}

#[derive(Deserialize)]
struct Target {
    architecture: String,
    machines: Vec<String>,
}

impl Described {
    /// The two files of one that starts any system on the PC we make. Those with Secure Boot want
    /// a machine with more, or keys that hideOS is not signed with.
    fn usable(self) -> Option<Firmware> {
        let has = |name: &str| self.features.iter().any(|one| one == name);
        let is_for_us = self.targets.iter().any(|target| {
            target.architecture == "x86_64"
                && target.machines.iter().any(|one| one.starts_with("pc-q35"))
        });
        let fits = is_for_us
            && self.interface_types.iter().any(|one| one == "uefi")
            && self.mapping.device == "flash"
            && !has("requires-smm")
            && !has("secure-boot")
            && !has("enrolled-keys");
        let firmware = Firmware {
            code: self.mapping.executable?,
            settings: self.mapping.nvram_template?,
        };
        (fits && firmware.code.file.is_file() && firmware.settings.file.is_file())
            .then_some(firmware)
    }
}

/// The first that can be used of those described in `folders`. They are taken in the order of
/// their files' names, and a file hides those of its name in the folders after its own.
fn firmware(folders: &[PathBuf]) -> Option<Firmware> {
    let mut files = std::collections::BTreeMap::new();
    for folder in folders {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let file = entry.path();
            if file.extension().is_some_and(|end| end == "json") {
                files.entry(entry.file_name()).or_insert(file);
            }
        }
    }
    files.values().find_map(|file| described(file)?.usable())
}

fn described(file: &Path) -> Option<Described> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn describe(code: &Path, features: &str) -> String {
        format!(
            r#"{{"description":"UEFI","interface-types":["uefi"],
               "mapping":{{"device":"flash","executable":{{"filename":{code:?},"format":"qcow2"}},
                           "nvram-template":{{"filename":{code:?},"format":"raw"}}}},
               "targets":[{{"architecture":"x86_64","machines":["pc-i440fx-*","pc-q35-*"]}}],
               "features":[{features}],"tags":[]}}"#
        )
    }

    #[test]
    fn the_firmware_that_starts_any_system() {
        let home = tempfile::tempdir().unwrap();
        let folder = |name: &str| {
            let folder = home.path().join(name);
            std::fs::create_dir(&folder).unwrap();
            folder
        };
        let (own, system) = (folder("own"), folder("system"));
        let both = [own.clone(), system.clone()];
        let (plain, better) = (home.path().join("plain.fd"), home.path().join("better.fd"));
        std::fs::write(&plain, "").unwrap();
        std::fs::write(&better, "").unwrap();
        assert_eq!(firmware(&both), None);

        let put = |folder: &Path, name: &str, text: &str| {
            std::fs::write(folder.join(name), text).unwrap();
        };
        put(
            &system,
            "40-keys.json",
            &describe(&better, r#""secure-boot","enrolled-keys""#),
        );
        put(
            &system,
            "50-smm.json",
            &describe(&better, r#""requires-smm""#),
        );
        put(
            &system,
            "55-gone.json",
            &describe(Path::new("/no/such.fd"), ""),
        );
        put(&system, "56-broken.json", "{");
        put(&system, "60-plain.json", &describe(&plain, r#""acpi-s3""#));
        put(&system, "70-later.json", &describe(&better, ""));
        let found = firmware(&both).unwrap();
        assert_eq!(
            (found.code.file, found.code.format),
            (plain, "qcow2".into())
        );
        assert_eq!(found.settings.format, "raw");

        // The user hides one with an empty file, or puts another in front.
        put(&own, "60-plain.json", "");
        assert_eq!(firmware(&both).unwrap().code.file, better);
    }

    #[test]
    fn what_the_packages_are_called() {
        let debian = packages("ID=ubuntu\nID_LIKE=debian\n");
        assert_eq!((debian.0, debian.1), ("qemu-system-x86", "ovmf"));
        assert_eq!(packages("ID=fedora\n").1, "edk2-ovmf");
        assert_eq!(packages("ID=cachyos\nID_LIKE=arch\n").0, "qemu-desktop");
        let suse = packages("ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n");
        assert_eq!(suse.0, "qemu-x86");
        assert_eq!(packages("ID=other").0, "QEMU for x86-64");
        let all = Lacks::Packages(vec![debian.0, debian.2, debian.1]).to_string();
        assert!(all.contains(
            "packages qemu-system-x86, qemu-system-modules-opengl and ovmf: install them"
        ));
        let one = Lacks::Packages(vec![debian.1]).to_string();
        assert!(one.contains("the package ovmf: install it with"));
    }
}
