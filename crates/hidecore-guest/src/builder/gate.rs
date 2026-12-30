//! What stands between a builder and every network (ADR 0045, 5): a network namespace of its own, with
//! rules that the builder's root cannot reach.
//!
//! ```text
//! the engine's namespace ── builderN │ out  the gate  in │ eth0  the builder
//! ```
//!
//! The rules are in the gate alone, where nobody else has any: Docker makes and orders its own in the
//! engine's namespace. There, one more thing is refused, whatever its address: what comes from a gate goes out by the
//! way that leads to the Internet, or not at all. So containers, machines and the cluster are
//! out of reach also if their networks have unusual numbers.

use std::fs::{self, File};
use std::io::{self, Write};
use std::net::Ipv4Addr;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use hidecore_core::builder::{Network, Reach};
use rustix::thread::{LinkNameSpaceType, UnshareFlags, move_into_link_name_space};
use serde::{Deserialize, Serialize};

use crate::init::{NETWORK, boxed};
use crate::machine::net::{IP, alone, free, run, set_up};
use crate::reaper::reaper;
use crate::sys;

const IPTABLES: &str = "/usr/sbin/iptables";
const RESTORE: &str = "/usr/sbin/iptables-restore";

/// Networks to choose from, as the machines have theirs. A gate and its builder have sixteen addresses
/// of one.
const NETWORKS: [[u8; 3]; 4] = [[10, 87, 24], [10, 213, 62], [172, 16, 88], [192, 168, 214]];

/// So many builders can run at once.
const MOST: usize = 16;

/// Which of them do.
static SLOTS: Mutex<[bool; MOST]> = Mutex::new([false; MOST]);

/// The place of one, for as long as it is kept.
struct Slot(usize);

impl Slot {
    fn take() -> io::Result<Self> {
        let mut slots = SLOTS.lock().expect("never poisoned");
        let free = slots.iter().position(|taken| !taken);
        let free =
            free.ok_or_else(|| io::Error::other(format!("{MOST} computers build here already")))?;
        slots[free] = true;
        Ok(Self(free))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        SLOTS.lock().expect("never poisoned")[self.0] = false;
    }
}

/// Addresses that are nobody's on the Internet, or not a single computer's.
const SPECIAL: [Network; 10] = [
    Network::new([0, 0, 0, 0], 8),
    Network::new([127, 0, 0, 0], 8),
    // Also where clouds tell a computer its secrets.
    Network::new([169, 254, 0, 0], 16),
    Network::new([192, 0, 0, 0], 24),
    Network::new([192, 0, 2, 0], 24),
    Network::new([198, 18, 0, 0], 15),
    Network::new([198, 51, 100, 0], 24),
    Network::new([203, 0, 113, 0], 24),
    Network::new([224, 0, 0, 0], 4),
    Network::new([240, 0, 0, 0], 4),
];

/// Private ones: homes and companies, and what providers and some VPNs have between them.
const PRIVATE: [Network; 4] = [
    Network::new([10, 0, 0, 0], 8),
    Network::new([100, 64, 0, 0], 10),
    Network::new([172, 16, 0, 0], 12),
    Network::new([192, 168, 0, 0], 16),
];

/// A gate, as the builder's launcher hears of it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Gate {
    /// Its network namespace.
    place: PathBuf,
    network: [u8; 3],
    /// Which of the builders that run is behind it.
    slot: u8,
}

/// One that is there. It goes when this is dropped, once the builder has ended.
pub struct Open {
    pub gate: Gate,
    namespace: OwnedFd,
    /// Where the kernel says how many connections it keeps track of there.
    connections: File,
    /// The way from the engine's namespace to the Internet, when it was made.
    way_out: String,
    /// Given back last: the next one has the same names.
    _slot: Slot,
}

impl Gate {
    fn address(&self, last: u8) -> Ipv4Addr {
        let [a, b, c] = self.network;
        Ipv4Addr::new(a, b, c, self.slot * 16 + last)
    }

    /// The engine's side of it, its own two, and the builder's.
    fn engine(&self) -> Ipv4Addr {
        self.address(1)
    }
    fn out(&self) -> Ipv4Addr {
        self.address(2)
    }
    fn inner(&self) -> Ipv4Addr {
        self.address(5)
    }
    fn builder(&self) -> Ipv4Addr {
        self.address(6)
    }

    fn interface(&self) -> String {
        format!("builder{}", self.slot)
    }

    /// Runs in the builder's launcher, which has children of its own: no reaper here.
    pub fn connect(&self, pid: u32) -> io::Result<()> {
        let namespace = File::open(&self.place)?;
        let (pid, inner) = (pid.to_string(), format!("{}/30", self.inner()));
        there(namespace.as_fd(), move || {
            alone(&[
                "link", "add", "in", "type", "veth", "peer", "name", "eth0", "netns", &pid,
            ])?;
            alone(&["address", "add", &inner, "dev", "in"])?;
            alone(&["link", "set", "in", "up"])
        })
    }

    pub fn configure(&self) -> io::Result<()> {
        no_ipv6()?;
        set_up(&format!("{}/30", self.builder()), &self.inner().to_string())
    }
}

impl Open {
    /// Makes one, with its rules, before anything is behind it.
    pub fn new(reach: &Reach) -> io::Result<Self> {
        let slot = Slot::take()?;
        let routes = routes()?;
        let network = network(&routes)?;
        let way_out = way_out(&routes)
            .ok_or_else(|| io::Error::other("there is no way to the Internet"))?
            .to_owned();
        let namespace = std::thread::spawn(|| {
            sys::unshare(UnshareFlags::NEWNET)?;
            Ok::<OwnedFd, io::Error>(File::open("/proc/thread-self/ns/net")?.into())
        });
        let namespace = namespace.join().expect("does not panic")?;
        let place = format!("/proc/{}/fd/{}", std::process::id(), namespace.as_raw_fd());
        // The kernel begins to with the first rule that asks, and has the file from then on.
        let shut = rules("", false, &[]);
        let connections = there(namespace.as_fd(), move || {
            restore(&shut)?;
            File::open("/proc/sys/net/netfilter/nf_conntrack_count")
        })?;
        let open = Self {
            gate: Gate {
                place: place.into(),
                network,
                slot: u8::try_from(slot.0).expect("fewer than MOST"),
            },
            namespace,
            connections,
            way_out,
            _slot: slot,
        };
        let gate = &open.gate;
        // Shut before it leads anywhere.
        open.allow(reach)?;
        let ours = gate.interface();
        let at = gate.place.to_string_lossy();
        run(
            IP,
            &[
                "link", "add", &ours, "type", "veth", "peer", "name", "out", "netns", &at,
            ],
        )?;
        open.only_out("--append")?;
        run(
            IP,
            &[
                "address",
                "add",
                &format!("{}/30", gate.engine()),
                "dev",
                &ours,
            ],
        )?;
        run(IP, &["link", "set", &ours, "up"])?;
        let (out, engine) = (format!("{}/30", gate.out()), gate.engine().to_string());
        there(open.namespace.as_fd(), move || {
            no_ipv6()?;
            fs::write("/proc/sys/net/ipv4/ip_forward", "1")?;
            run(IP, &["address", "add", &out, "dev", "out"])?;
            run(IP, &["link", "set", "out", "up"])?;
            run(IP, &["route", "add", "default", "via", &engine])
        })?;
        Ok(open)
    }

    /// Puts the rules for what the builder may reach in the place of those that are there, all at
    /// once. They are for connections that are open, too.
    pub fn allow(&self, reach: &Reach) -> io::Result<()> {
        let servers = fs::read_to_string(Path::new(NETWORK).join("resolv.conf"))?;
        let mut refused = reach.refused.clone();
        if !refused.iter().all(Network::is_sound) {
            return Err(io::Error::other("a network that is none"));
        }
        // Containers and machines, which would not answer in any case: this says so at once. And
        // the host is in the network that the VM has with it.
        refused.extend(connected(&routes()?, |interface| {
            interface != self.way_out || !boxed()
        }));
        let rules = rules(&servers, reach.private_networks, &refused);
        there(self.namespace.as_fd(), move || restore(&rules))
    }

    /// How many connections go through it, with those that ended a moment ago.
    pub fn connections(&self) -> io::Result<u64> {
        let mut text = [0; 20];
        let length = self.connections.read_at(&mut text, 0)?;
        let text = str::from_utf8(&text[..length]).map_err(io::Error::other)?;
        text.trim().parse().map_err(io::Error::other)
    }

    /// In the engine's namespace: from the gate only out, and from its one address.
    fn only_out(&self, how: &str) -> io::Result<()> {
        let (from, own) = (self.gate.interface(), format!("{}/32", self.gate.out()));
        let mangle = |rest: &[&str]| {
            let begin = ["--wait", "--table", "mangle", how];
            run(IPTABLES, &[&begin, rest].concat())
        };
        mangle(&[
            "FORWARD",
            "--in-interface",
            &from,
            "!",
            "--out-interface",
            &self.way_out,
            "--jump",
            "DROP",
        ])?;
        mangle(&[
            "FORWARD",
            "--in-interface",
            &from,
            "!",
            "--source",
            &own,
            "--jump",
            "DROP",
        ])?;
        mangle(&["INPUT", "--in-interface", &from, "--jump", "DROP"])?;
        run(
            IPTABLES,
            &[
                "--wait",
                "--table",
                "nat",
                how,
                "POSTROUTING",
                "--source",
                &own,
                "--out-interface",
                &self.way_out,
                "--jump",
                "MASQUERADE",
            ],
        )
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // The interface goes with the namespace, which may take a moment, and its name is wanted again.
        let interface = self.gate.interface();
        for result in [
            run(IP, &["link", "delete", &interface]),
            self.only_out("--delete"),
        ] {
            if let Err(error) = result {
                log!("the gate {interface}: {error}");
            }
        }
    }
}

/// Runs `work` in a network namespace, with what it starts. So does `/proc/sys/net`, which is as of
/// the thread that asks.
fn there<T: Send>(
    namespace: BorrowedFd,
    work: impl FnOnce() -> io::Result<T> + Send,
) -> io::Result<T> {
    std::thread::scope(|scope| {
        let thread = scope.spawn(|| {
            move_into_link_name_space(namespace, Some(LinkNameSpaceType::Network))?;
            work()
        });
        thread.join().expect("does not panic")
    })
}

/// The rules are for IPv4, and a gate has nothing else.
fn no_ipv6() -> io::Result<()> {
    for which in ["all", "default"] {
        let file = format!("/proc/sys/net/ipv6/conf/{which}/disable_ipv6");
        match fs::write(file, "1") {
            // A kernel without it.
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

fn restore(rules: &str) -> io::Result<()> {
    let mut command = Command::new(RESTORE);
    let (reader, writer) = io::pipe()?;
    command.arg("--wait").stdin(reader).stdout(Stdio::null());
    let mut spawned = reaper().spawn(command.stderr(Stdio::piped()))?;
    drop(command);
    { writer }.write_all(rules.as_bytes())?;
    let said = spawned.stderr.take().map(io::read_to_string);
    let exit = spawned.exit.recv().map_err(io::Error::other)?;
    if exit.code == Some(0) {
        return Ok(());
    }
    let said = said.transpose()?.unwrap_or_default();
    Err(io::Error::other(format!(
        "{RESTORE}: {exit}: {}",
        said.trim()
    )))
}

fn rules(servers: &str, private_networks: bool, refused: &[Network]) -> String {
    let mut rules = String::from(
        "*filter\n\
         :INPUT DROP [0:0]\n\
         :FORWARD DROP [0:0]\n\
         :OUTPUT ACCEPT [0:0]\n\
         -A FORWARD -i out -o in -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT\n",
    );
    let mut rule = |what: &str| {
        rules += &format!("-A FORWARD -i in -o out {what}\n");
    };
    let servers = servers.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some("nameserver")).then(|| words.next()?.parse().ok())?
    });
    for server in servers {
        let server: Ipv4Addr = server;
        for protocol in ["udp", "tcp"] {
            rule(&format!(
                "-d {server}/32 -p {protocol} --dport 53 -j ACCEPT"
            ));
        }
    }
    let private = PRIVATE.iter().filter(|_| !private_networks);
    for network in SPECIAL.iter().chain(private).chain(refused) {
        // At once, instead of a build that waits for nothing.
        rule(&format!(
            "-d {network} -j REJECT --reject-with icmp-admin-prohibited"
        ));
    }
    rule("-j ACCEPT");
    rules
        + "COMMIT\n\
         *nat\n\
         :POSTROUTING ACCEPT [0:0]\n\
         -A POSTROUTING -o out -j MASQUERADE\n\
         COMMIT\n"
}

fn routes() -> io::Result<String> {
    let (exit, routes, _) = reaper().output(Command::new(IP).args(["-4", "route"]))?;
    if exit.code == Some(0) {
        Ok(routes)
    } else {
        Err(io::Error::other(format!("the routes: {exit}")))
    }
}

/// The network of the gates: the one that they have, or one that is free.
fn network(routes: &str) -> io::Result<[u8; 3]> {
    let own = NETWORKS.into_iter().find(|[a, b, c]| {
        let begin = format!("{a}.{b}.{c}.");
        routes
            .lines()
            .any(|line| line.starts_with(&begin) && line.contains(" dev builder"))
    });
    own.or_else(|| free(&NETWORKS, routes))
        .ok_or_else(|| io::Error::other("no network is free"))
}

/// The interface that the default route goes to, in `ip route`'s words.
fn way_out(routes: &str) -> Option<&str> {
    let default = routes.lines().find(|line| line.starts_with("default "))?;
    let mut words = default.split_whitespace();
    words.find(|word| *word == "dev")?;
    words.next()
}

/// The networks that some interfaces are in.
fn connected(routes: &str, which: impl Fn(&str) -> bool) -> Vec<Network> {
    let of = |line: &str| {
        let mut words = line.split_whitespace();
        let to = words.next()?;
        words.find(|word| *word == "dev")?;
        let direct = !line.contains(" via ") && which(words.next()?);
        let (address, bits) = to.split_once('/').unwrap_or((to, "32"));
        direct.then_some(Network {
            address: address.parse().ok()?,
            bits: bits.parse().ok()?,
        })
    };
    routes.lines().filter_map(of).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROUTES: &str = "default via 192.168.64.1 dev eth0 metric 1\n\
        10.87.24.16/30 dev builder1 scope link src 10.87.24.17\n\
        172.17.0.0/16 dev docker0 scope link src 172.17.0.1\n\
        192.168.64.0/24 dev eth0 scope link src 192.168.64.7\n";

    #[test]
    fn the_way_out_and_what_is_near() {
        assert_eq!(way_out(ROUTES), Some("eth0"));
        assert_eq!(way_out("default dev eth0 scope link \n"), Some("eth0"));
        assert_eq!(way_out("172.17.0.0/16 dev docker0\n"), None);
        let near = Network::new([192, 168, 64, 0], 24);
        assert_eq!(connected(ROUTES, |interface| interface == "eth0"), [near]);
        assert_eq!(network(ROUTES).unwrap(), NETWORKS[0]);
        assert_eq!(network("10.0.0.0/8 dev eth0\n").unwrap(), NETWORKS[2]);
    }

    #[test]
    fn names_are_asked_for_before_all_is_refused() {
        let own = Network::new([93, 184, 1, 2], 32);
        let servers = "search home\nnameserver 169.254.1.53\nnameserver fe80::1\n";
        let rules = rules(servers, false, &[own]);
        let at = |what: &str| {
            rules
                .find(what)
                .unwrap_or_else(|| panic!("{what}: {rules}"))
        };
        let last = at("-A FORWARD -i in -o out -j ACCEPT");
        for refused in ["169.254.0.0/16", "192.168.0.0/16", "93.184.1.2/32"] {
            assert!(at(&format!("-d {refused} -j REJECT")) < last);
        }
        assert!(at("-d 169.254.1.53/32 -p udp --dport 53") < at("-d 169.254.0.0/16"));
        assert!(!rules.contains("fe80"));
    }

    #[test]
    fn private_networks_can_be_opened_but_not_the_computer() {
        let own = Network::new([192, 168, 1, 5], 32);
        let rules = rules("", true, &[own]);
        assert!(!rules.contains("-d 192.168.0.0/16"));
        assert!(rules.contains("-d 192.168.1.5/32 -j REJECT"));
        assert!(rules.contains("-d 169.254.0.0/16 -j REJECT"));
        assert!(rules.contains("-d 127.0.0.0/8 -j REJECT"));
    }
}
