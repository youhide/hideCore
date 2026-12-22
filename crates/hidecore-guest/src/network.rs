//! The guest's network (ADR 0011): the loopback, and `eth0` brought up and
//! configured by busybox's `udhcpc` from Virtualization.framework's NAT,
//! which also writes `/etc/resolv.conf` and renews the lease. The VM
//! forwards IPv4: it is the router of its containers.

use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::init::NETWORK;
use crate::reaper::{Service, reaper, supervise};

/// How long the first address may take before the VM is used without one.
const FIRST: Duration = Duration::from_secs(10);

/// When the network was started.
static BEGUN: OnceLock<Instant> = OnceLock::new();

pub fn start() -> Service {
    let _ = BEGUN.set(Instant::now());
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
            // A lost packet costs a second, not the three it does otherwise,
            // and the address is asked for until it comes.
            "-T",
            "1",
            "-t",
            "5",
            "-A",
            "1",
        ]);
        command
    })
}

/// Waits for the VM's first address, which mostly is there before Docker is:
/// what a client asks for first may be a download.
pub async fn ready() {
    let until = BEGUN.get().map(|begun| *begun + FIRST);
    while until.is_some_and(|until| Instant::now() < until) {
        // Empty until the address comes.
        let servers = Path::new(NETWORK).join("resolv.conf");
        if std::fs::metadata(servers).is_ok_and(|file| file.len() > 0) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
