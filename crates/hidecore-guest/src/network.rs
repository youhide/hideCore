//! The guest's network (ADR 0011): the loopback, and `eth0` brought up and
//! configured by busybox's `udhcpc` from Virtualization.framework's NAT,
//! which also writes `/etc/resolv.conf` and renews the lease. The VM
//! forwards IPv4: it is the router of its containers.

use std::process::Command;

use crate::reaper::{Service, reaper, supervise};

pub fn start() -> Service {
    // The VM routes for its containers, whichever firewall Docker uses.
    if let Err(error) = std::fs::write("/proc/sys/net/ipv4/ip_forward", "1") {
        log!("IPv4 forwarding: {error}");
    }
    for interface in ["lo", "eth0"] {
        match reaper().output(Command::new("/sbin/ip").args(["link", "set", interface, "up"])) {
            Ok((exit, _, stderr)) if exit.code != Some(0) => {
                log!("{interface}: {exit}: {}", stderr.trim());
            }
            Err(error) => log!("{interface}: {error}"),
            Ok(_) => {}
        }
    }
    supervise("udhcpc", || {
        let mut command = Command::new("/sbin/udhcpc");
        command.args([
            "-f",
            "-i",
            "eth0",
            "-s",
            "/usr/share/udhcpc/default.script",
            "-x",
            "hostname:hidecore",
        ]);
        command
    })
}
