//! Programs for another architecture, through `binfmt_misc` (ADR 0014):
//! x86_64 through Rosetta when the host shares it, otherwise through QEMU,
//! whose rules the base image carries in `/usr/lib/binfmt.d` (`qemu-x86_64`
//! on arm64, `qemu-aarch64` on x86_64).
//!
//! Every rule has the `F` flag: the kernel opens the interpreter when it is
//! registered, so containers find it whatever their root.

use std::fs;
use std::io;
use std::path::Path;

use hidecore_core::guest::ROSETTA_TAG;
use rustix::mount::MountFlags;

use crate::init::mount_fs;

const BINFMT_MISC: &str = "/proc/sys/fs/binfmt_misc";
const RULES: &str = "/usr/lib/binfmt.d";
/// Where Rosetta's share is mounted.
const ROSETTA: &str = "/run/rosetta";

/// x86-64 ELF executables to Rosetta: the rule Apple documents for Linux
/// VMs, with the interpreter at [`ROSETTA`].
const ROSETTA_RULE: &str = concat!(
    r":rosetta:M::\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x02\x00\x3e\x00",
    r":\xff\xff\xff\xff\xff\xfe\xfe\x00\xff\xff\xff\xff\xff\xff\xff\xff\xfe\xff\xff\xff",
    ":/run/rosetta/rosetta:CF",
);

/// Registers the interpreters; returns their names.
pub fn register(rosetta: bool) -> io::Result<Vec<String>> {
    mount_fs(
        "binfmt_misc",
        BINFMT_MISC,
        "binfmt_misc",
        MountFlags::empty(),
        "",
    )?;
    let mut registered = Vec::new();
    if rosetta {
        fs::create_dir_all(ROSETTA)?;
        match mount_fs(ROSETTA_TAG, ROSETTA, "virtiofs", MountFlags::RDONLY, "")
            .and_then(|()| write_rule(ROSETTA_RULE))
        {
            Ok(()) => registered.push("rosetta".to_owned()),
            Err(error) => log!("Rosetta: {error}; QEMU instead"),
        }
    }
    let mut files: Vec<_> = match fs::read_dir(RULES) {
        Ok(entries) => entries.flatten().map(|entry| entry.path()).collect(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error),
    };
    files.sort();
    for file in files {
        for rule in fs::read_to_string(&file)?.lines().filter_map(rule) {
            let name = name(rule);
            // Rosetta, when it is there, runs x86_64 in QEMU's place.
            if registered.iter().any(|done| done == "rosetta") && name == "qemu-x86_64" {
                continue;
            }
            match write_rule(rule) {
                Ok(()) => registered.push(name.to_owned()),
                Err(error) => log!("{}: {error}", file.display()),
            }
        }
    }
    Ok(registered)
}

/// A rule from a `binfmt.d` line: not a comment, not blank.
fn rule(line: &str) -> Option<&str> {
    let line = line.trim();
    (!line.is_empty() && !line.starts_with('#') && !line.starts_with(';')).then_some(line)
}

/// A rule's name: the field after its delimiter, its first character.
fn name(rule: &str) -> &str {
    let mut chars = rule.chars();
    let delimiter = chars.next().unwrap_or(':');
    chars.as_str().split(delimiter).next().unwrap_or("")
}

fn write_rule(rule: &str) -> io::Result<()> {
    fs::write(Path::new(BINFMT_MISC).join("register"), rule)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_rules() {
        assert_eq!(rule("  # a comment"), None);
        assert_eq!(rule(""), None);
        assert_eq!(name(ROSETTA_RULE), "rosetta");
        assert_eq!(
            name(r":qemu-aarch64:M::\x7fELF:\xff:/usr/bin/qemu-aarch64:FP"),
            "qemu-aarch64"
        );
        // Rosetta's rule matches x86-64 (machine 0x3e) executables.
        assert!(ROSETTA_RULE.contains(r"\x02\x00\x3e\x00:"));
        assert!(ROSETTA_RULE.ends_with(":/run/rosetta/rosetta:CF"));
    }
}
