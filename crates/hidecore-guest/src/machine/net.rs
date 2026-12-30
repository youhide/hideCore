//! The machines' network (ADR 0023, 5): a bridge in the VM, an address on it
//! for each, and the way out behind the VM's own address.

use std::fs::{self, File};
use std::io;
use std::net::Ipv4Addr;
use std::os::fd::AsFd;
use std::process::Command;
use std::sync::Mutex;

use rustix::thread::{LinkNameSpaceType, move_into_link_name_space};
use serde::{Deserialize, Serialize};

use crate::builder::gate::Gate;
use crate::reaper::reaper;

const BRIDGE: &str = "hidecore0";

/// Networks to choose from, each `/24`: the first that the VM has no other way
/// to. Docker takes its own from `172.17.0.0` on and from `192.168.0.0`, and
/// leaves alone what is in use.
const NETWORKS: [[u8; 3]; 4] = [[10, 87, 23], [10, 213, 61], [172, 16, 87], [192, 168, 213]];

pub const IP: &str = "/sbin/ip";

/// How many machines fit in it, with the bridge's own address and two that
/// mean something else.
pub const MOST: u32 = 253;

/// A machine's place on the bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    network: [u8; 3],
    host: u8,
}

/// How a machine gets to the network.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Way {
    /// Over the machines' bridge, as the one with this number.
    Bridge { number: u32, address: Address },
    /// Through a gate of its own, as a builder.
    Gate(Gate),
}

impl Way {
    /// Gives an interface, `eth0`, to the network namespace of `pid`.
    pub fn connect(&self, pid: u32) -> io::Result<()> {
        match self {
            Self::Bridge { number, .. } => interface(*number, pid),
            Self::Gate(gate) => gate.connect(pid),
        }
    }

    /// Sets up the network namespace this process is in.
    pub fn configure(&self) -> io::Result<()> {
        match self {
            Self::Bridge { address, .. } => address.configure(),
            Self::Gate(gate) => gate.configure(),
        }
    }
}

/// Makes the bridge, once, and says which network it has.
pub fn bridge() -> io::Result<[u8; 3]> {
    // Two machines may start together.
    static MAKING: Mutex<()> = Mutex::new(());
    let _making = MAKING.lock().expect("never poisoned");
    let (exit, addresses, _) = reaper().output(Command::new(IP).args(["-4", "route"]))?;
    if exit.code != Some(0) {
        return Err(io::Error::other(format!("the routes: {exit}")));
    }
    if let Some(network) = NETWORKS.into_iter().find(|network| {
        let [a, b, c] = network;
        addresses.contains(&format!("{a}.{b}.{c}.0/24 dev {BRIDGE}"))
    }) {
        return Ok(network);
    }
    let network = free(&NETWORKS, &addresses);
    let network = network.ok_or_else(|| io::Error::other("no network is free"))?;
    let [a, b, c] = network;
    let subnet = format!("{a}.{b}.{c}.0/24");
    run(IP, &["link", "add", BRIDGE, "type", "bridge"])?;
    let own = format!("{a}.{b}.{c}.1/24");
    run(IP, &["address", "add", &own, "dev", BRIDGE])?;
    run(IP, &["link", "set", BRIDGE, "up"])?;
    run(
        "/usr/sbin/iptables",
        &[
            "--wait",
            "--table",
            "nat",
            "--append",
            "POSTROUTING",
            "--source",
            &subnet,
            "!",
            "--out-interface",
            BRIDGE,
            "--jump",
            "MASQUERADE",
        ],
    )?;
    Ok(network)
}

/// The first network that no route in `ip route`'s words goes into.
pub fn free(networks: &[[u8; 3]], routes: &str) -> Option<[u8; 3]> {
    let taken = |network: &[u8; 3]| {
        routes.lines().any(|line| {
            let to = line.split_whitespace().next().unwrap_or_default();
            let (base, bits) = to.split_once('/').unwrap_or((to, "32"));
            let (Ok(base), Ok(bits)) = (base.parse::<Ipv4Addr>(), bits.parse::<u32>()) else {
                return false;
            };
            // Whether one holds the other.
            let mask = u32::MAX.checked_shl(32 - bits.min(24)).unwrap_or(0);
            let [a, b, c] = *network;
            u32::from(base) & mask == u32::from(Ipv4Addr::new(a, b, c, 0)) & mask
        })
    };
    networks.iter().copied().find(|network| !taken(network))
}

/// Gives the machine with this number an interface: one end on the bridge, the
/// other, `eth0`, in the network namespace of `pid`.
fn interface(number: u32, pid: u32) -> io::Result<()> {
    let ours = format!("machine{number}");
    let pid = pid.to_string();
    // Runs before the machine has an init, in a process that has children of
    // its own: no reaper here.
    alone(&[
        "link", "add", &ours, "type", "veth", "peer", "name", "eth0", "netns", &pid,
    ])?;
    alone(&["link", "set", &ours, "master", BRIDGE, "up"])
}

/// Lets everybody in the machine whose PID 1 `pid` is use `ping`, as distributions
/// mean to: their own way names groups that no machine has. `last` is the last group
/// there is here, since the machine's are not all together.
pub fn allow_ping(pid: u32, last: u32) -> io::Result<()> {
    let network = File::open(format!("/proc/{pid}/ns/net"))?;
    // What is in /proc/sys/net depends on the thread that asks.
    let there = std::thread::spawn(move || {
        move_into_link_name_space(network.as_fd(), Some(LinkNameSpaceType::Network))?;
        fs::write("/proc/sys/net/ipv4/ping_group_range", format!("0 {last}"))
    });
    there.join().expect("does not panic")
}

impl Address {
    pub fn new(network: [u8; 3], number: u32) -> Self {
        Self {
            network,
            host: u8::try_from(number + 2).expect("fewer machines than MOST"),
        }
    }

    fn configure(&self) -> io::Result<()> {
        let [a, b, c] = self.network;
        let own = format!("{a}.{b}.{c}.{}/24", self.host);
        set_up(&own, &format!("{a}.{b}.{c}.1"))
    }
}

/// Has `eth0` as the only way out of this process's network namespace.
pub fn set_up(own: &str, router: &str) -> io::Result<()> {
    alone(&["link", "set", "lo", "up"])?;
    alone(&["address", "add", own, "dev", "eth0"])?;
    alone(&["link", "set", "eth0", "up"])?;
    alone(&["route", "add", "default", "via", router])
}

pub fn run(program: &str, args: &[&str]) -> io::Result<()> {
    let (exit, _, stderr) = reaper().output(Command::new(program).args(args))?;
    if exit.code == Some(0) {
        return Ok(());
    }
    let what = args.join(" ");
    Err(io::Error::other(format!(
        "{program} {what}: {exit}: {}",
        stderr.trim()
    )))
}

pub fn alone(args: &[&str]) -> io::Result<()> {
    let output = Command::new(IP).args(args).output()?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    let what = args.join(" ");
    Err(io::Error::other(format!("ip {what}: {}", said.trim())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_network_nobody_else_has() {
        let usual = "default via 192.168.64.1 dev eth0\n\
                     172.17.0.0/16 dev docker0 scope link\n\
                     192.168.64.0/24 dev eth0 scope link\n";
        assert_eq!(free(&NETWORKS, usual), Some(NETWORKS[0]));
        assert_eq!(free(&NETWORKS, "10.0.0.0/8 dev eth0"), Some(NETWORKS[2]));
        assert_eq!(free(&NETWORKS, "10.87.23.0/28 dev br-1"), Some(NETWORKS[1]));
        assert_eq!(free(&NETWORKS, "10.87.23.7 dev eth0"), Some(NETWORKS[1]));
        assert_eq!(free(&NETWORKS, "0.0.0.0/0 dev eth0"), None);
    }
}
