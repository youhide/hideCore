//! What makes a distribution's container image a system of its own (ADR 0023,
//! 2 to 4): its init and what comes with it, and the user.

use std::fs;
use std::io::{self, Read};
use std::path::Path;

use hidecore_core::machine::NewMachine;
use hidecore_guest::root::Root;
use hidecore_guest::users::{Files, USER};

use super::user_of;

/// What Ubuntu's image leaves out and a computer has. The rest is one
/// `apt install` away.
const UBUNTU: &str = "systemd systemd-sysv dbus dbus-user-session libpam-systemd sudo \
     openssh-server ca-certificates curl iproute2 iputils-ping less nano procps tzdata \
     bash-completion";

/// Units that a machine has no use for, or that fail in one.
const MASKED: [&str; 9] = [
    // The VM's kernel has no modules.
    "systemd-modules-load.service",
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
];

/// The script that installs an init, run as the machine's root.
pub fn script(distro: &str) -> String {
    debug_assert_eq!(distro, "ubuntu");
    // The image leaves out manuals and keeps no downloads, as is right for a
    // container. `policy-rc.d` keeps services from starting, which is right
    // only for now.
    format!(
        "set -e\n\
         export DEBIAN_FRONTEND=noninteractive HOME=/root\n\
         rm -f /etc/dpkg/dpkg.cfg.d/excludes\n\
         rm -f /etc/apt/apt.conf.d/docker-clean /etc/apt/apt.conf.d/docker-no-languages\n\
         printf '#!/bin/sh\\nexit 101\\n' > /usr/sbin/policy-rc.d\n\
         chmod 755 /usr/sbin/policy-rc.d\n\
         apt-get update --quiet\n\
         apt-get install --quiet --yes --no-install-recommends {UBUNTU}\n\
         apt-get clean\n\
         rm -f /usr/sbin/policy-rc.d\n"
    )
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
pub fn before(root: &Path, name: &str) -> io::Result<()> {
    let root = Root::at(root)?;
    root.link("/run/hidecore/network/resolv.conf", "/etc/resolv.conf")?;
    root.write("/etc/hostname", &format!("{name}\n"), 0o644)?;
    let hosts = format!(
        "127.0.0.1\tlocalhost\n127.0.1.1\t{name}\n::1\tlocalhost ip6-localhost ip6-loopback\n"
    );
    root.write("/etc/hosts", &hosts, 0o644)
}

/// The rest, after it.
pub fn after(path: &Path, new: &NewMachine, id: &str) -> io::Result<()> {
    let root = Root::at(path)?;
    root.write("/etc/machine-id", &format!("{id}\n"), 0o444)?;
    for unit in MASKED {
        root.link("/dev/null", &format!("/etc/systemd/system/{unit}"))?;
    }
    if let Some(zone) = &new.zone {
        let zone = format!("/usr/share/zoneinfo/{zone}");
        if root.has(&zone) {
            root.link(&zone, "/etc/localtime")?;
        }
    }
    root.write("/etc/default/locale", "LANG=C.UTF-8\n", 0o644)?;

    let user = user_of(new);
    let before = Files {
        passwd: root.read("/etc/passwd")?,
        group: root.read("/etc/group")?,
        shadow: root.read("/etc/shadow")?,
    };
    for home in before.homes_in_the_way() {
        // Nothing runs in the machine: its paths lead where they say.
        let _ = fs::remove_dir_all(path.join(home.trim_start_matches('/')));
    }
    let after = before.with_user(&user, "/bin/bash");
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
    let home = format!("/home/{user}");
    root.folder(&home)?;
    for name in [".bashrc", ".profile", ".bash_logout"] {
        if let Ok(text) = root.read(&format!("/etc/skel/{name}")) {
            let file = format!("{home}/{name}");
            root.write(&file, &text, 0o644)?;
            root.give(&file, USER, 0o644)?;
        }
    }
    root.give(&home, USER, 0o750)
}
