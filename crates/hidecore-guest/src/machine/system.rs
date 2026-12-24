//! What makes a distribution's container image a system of its own (ADR 0023,
//! 2 to 4): its init and what comes with it, and the user.

use std::fs;
use std::io::{self, Read};
use std::path::Path;

use hidecore_core::machine::NewMachine;
use hidecore_guest::users::{Files, USER};

use super::user_of;
use hidecore_guest::ids::Ids;

/// Units that a machine has no use for, or that fail in one. Those that a
/// distribution does not have do no harm.
const MASKED: [&str; 14] = [
    // The VM's kernel has no modules.
    "systemd-modules-load.service",
    // Of the whole kernel, where it has them: no machine may mount them.
    "sys-kernel-config.mount",
    "sys-kernel-debug.mount",
    "sys-kernel-tracing.mount",
    // Asks on a console that nobody reads.
    "systemd-firstboot.service",
    "console-getty.service",
    // The machine is on the network before its init starts.
    "systemd-networkd.service",
    "systemd-networkd.socket",
    "systemd-networkd-wait-online.service",
    "systemd-resolved.service",
    // Nothing listens: hideCore starts it for each connection.
    "ssh.service",
    "ssh.socket",
    "sshd.service",
    "sshd.socket",
];

/// What a distribution's machines have as PID 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Init {
    Systemd,
    /// Busybox's, which starts OpenRC.
    OpenRc,
}

impl Init {
    pub fn of(distro: &str) -> Self {
        match distro {
            "alpine" => Self::OpenRc,
            _ => Self::Systemd,
        }
    }

    /// Whether a PID 1 that ended with this exit code, and did not ask the kernel for
    /// anything, wants the machine to start again. In a container an init may have no other
    /// way to say so. systemd does ask the kernel, and with `systemctl exit` its code is
    /// whatever someone chose.
    pub fn starts_again(self, code: u8) -> bool {
        const START_AGAIN: u8 = 133;
        self != Self::Systemd && code == START_AGAIN
    }
}

/// The script that installs an init and what else a container image leaves out
/// and a computer has, run as the machine's root. The rest is one command of
/// the package manager away.
pub fn script(distro: &str) -> &'static str {
    match distro {
        "ubuntu" | "debian" => include_str!("setup/debian.sh"),
        "fedora" => include_str!("setup/fedora.sh"),
        "arch" => include_str!("setup/arch.sh"),
        "alpine" => include_str!("setup/alpine.sh"),
        other => unreachable!("{other} is not among DISTROS"),
    }
}

/// A machine ID, as systemd has them.
pub fn new_id() -> io::Result<String> {
    let mut bytes = [0; 16];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    // It is a random UUID.
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// What the script needs, before it runs.
pub fn before(root: &Path, ids: &Ids, name: &str) -> io::Result<()> {
    let root = ids.files(root)?;
    root.link("/run/hidecore/network/resolv.conf", "/etc/resolv.conf")?;
    root.write("/etc/hostname", &format!("{name}\n"), 0o644)?;
    let hosts = format!(
        "127.0.0.1\tlocalhost\n127.0.1.1\t{name}\n::1\tlocalhost ip6-localhost ip6-loopback\n"
    );
    root.write("/etc/hosts", &hosts, 0o644)
}

/// Where the machine's user has its home. A Linux computer's user has theirs at
/// `/home/NAME`, too, and a machine that is given that folder has it there: one
/// home for two systems would have both write the same settings and caches.
fn home_of(user: &str, on_linux: bool) -> String {
    if on_linux {
        format!("/home/{user}.machine")
    } else {
        format!("/home/{user}")
    }
}

/// The rest, after it.
pub fn after(path: &Path, ids: &Ids, new: &NewMachine, id: &str) -> io::Result<()> {
    let root = ids.files(path)?;
    root.write("/etc/machine-id", &format!("{id}\n"), 0o444)?;
    if Init::of(&new.distro) == Init::Systemd {
        for unit in MASKED {
            root.link("/dev/null", &format!("/etc/systemd/system/{unit}"))?;
        }
        // Debian and Ubuntu read the second one.
        for file in ["/etc/locale.conf", "/etc/default/locale"] {
            root.write(file, "LANG=C.UTF-8\n", 0o644)?;
        }
    }
    if let Some(zone) = &new.zone {
        let zone = format!("/usr/share/zoneinfo/{zone}");
        if root.has(&zone) {
            root.link(&zone, "/etc/localtime")?;
        }
    }

    let user = user_of(new);
    let home = home_of(&user, crate::init::boxed());
    let before = Files {
        passwd: root.read("/etc/passwd")?,
        group: root.read("/etc/group")?,
        shadow: root.read("/etc/shadow")?,
    };
    for home in before.homes_in_the_way() {
        // Nothing runs in the machine: its paths lead where they say.
        let _ = fs::remove_dir_all(path.join(home.trim_start_matches('/')));
    }
    let after = before.with_user(&user, &home, "/bin/bash");
    root.write("/etc/passwd", &after.passwd, 0o644)?;
    root.write("/etc/group", &after.group, 0o644)?;
    root.write("/etc/shadow", &after.shadow, 0o640)?;
    // By number: the user may be renamed. Without a password, since who has
    // the host's account has the machine.
    root.write(
        "/etc/sudoers.d/hidecore",
        &format!("#{USER} ALL=(ALL:ALL) NOPASSWD:ALL\n"),
        0o440,
    )?;
    root.folder(&home)?;
    for name in [".bashrc", ".profile", ".bash_profile", ".bash_logout"] {
        if let Ok(text) = root.read(&format!("/etc/skel/{name}")) {
            let file = format!("{home}/{name}");
            root.write(&file, &text, 0o644)?;
            root.give(&file, ids.on_disk(USER), 0o644)?;
        }
    }
    root.give(&home, ids.on_disk(USER), 0o750)
}

#[cfg(test)]
mod tests {
    use hidecore_core::machine::DISTROS;

    use super::*;

    #[test]
    fn who_starts_again_by_its_exit_code() {
        assert!(Init::OpenRc.starts_again(133));
        assert!(!Init::OpenRc.starts_again(0) && !Init::OpenRc.starts_again(1));
        assert!(!Init::Systemd.starts_again(133));
    }

    #[test]
    fn every_distribution_has_a_script() {
        for distro in &DISTROS {
            assert!(script(distro.id).contains("set -e\n"), "{}", distro.id);
        }
    }
}
