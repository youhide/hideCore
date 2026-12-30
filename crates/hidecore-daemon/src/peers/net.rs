//! What this computer's interfaces say: who is near, what a builder is not to reach, and
//! where this computer can be called.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use hidecore_core::builder::Network;
use hidecore_core::peers::PORT;
use hidecore_peers::door::Networks;

/// An address of one of the interfaces, and the bits of it that are the network's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interface {
    pub address: IpAddr,
    pub bits: u8,
}

/// Those that are up, without the computer's own loopback.
#[cfg(unix)]
pub fn interfaces() -> io::Result<Vec<Interface>> {
    use nix::net::if_::InterfaceFlags;

    let mut all = Vec::new();
    for one in nix::ifaddrs::getifaddrs()? {
        let up = one.flags.contains(InterfaceFlags::IFF_UP);
        if !up || one.flags.contains(InterfaceFlags::IFF_LOOPBACK) {
            continue;
        }
        let (Some(address), Some(mask)) = (one.address, one.netmask) else {
            continue;
        };
        if let (Some(address), Some(mask)) = (address.as_sockaddr_in(), mask.as_sockaddr_in()) {
            let bits = mask.ip().to_bits().count_ones() as u8;
            all.push(Interface {
                address: address.ip().into(),
                bits,
            });
        } else if let (Some(address), Some(mask)) =
            (address.as_sockaddr_in6(), mask.as_sockaddr_in6())
        {
            let bits = mask.ip().to_bits().count_ones() as u8;
            all.push(Interface {
                address: address.ip().into(),
                bits,
            });
        }
    }
    Ok(all)
}

#[cfg(not(unix))]
pub fn interfaces() -> io::Result<Vec<Interface>> {
    let all = hidecore_platform::addresses()?;
    Ok(all
        .into_iter()
        .filter(|(address, _)| !address.is_loopback())
        .map(|(address, bits)| Interface { address, bits })
        .collect())
}

/// Who may call: who is in one of them.
pub fn networks(all: &[Interface]) -> Networks {
    Networks::new(all.iter().map(|one| (one.address, one.bits)))
}

/// Private by their numbers, as the builder's gate has them.
fn is_private(address: Ipv4Addr) -> bool {
    let [a, b, ..] = address.octets();
    address.is_private() || (a == 100 && (64..128).contains(&b))
}

/// What a builder is refused whatever it is allowed: each of the computer's own addresses, and
/// each network it is in whose numbers do not say that it is private.
pub fn refused(all: &[Interface]) -> Vec<Network> {
    let mut refused = Vec::new();
    for one in all {
        let IpAddr::V4(address) = one.address else {
            continue;
        };
        refused.push(Network { address, bits: 32 });
        if one.bits > 0 && one.bits < 32 && !is_private(address) {
            let mask = u32::MAX << (32 - one.bits);
            refused.push(Network {
                address: Ipv4Addr::from_bits(address.to_bits() & mask),
                bits: one.bits,
            });
        }
    }
    refused.sort();
    refused.dedup();
    refused
}

/// Where this computer can be called, the likeliest first: its private addresses, the others,
/// and its name in the local network. `only` is the one address it listens on, if it is one.
pub fn shown(all: &[Interface], name: &str, port: u16, only: Option<IpAddr>) -> Vec<String> {
    let mut addresses: Vec<IpAddr> = match only {
        Some(only) if !only.is_unspecified() => vec![only],
        only => all
            .iter()
            .map(|one| one.address)
            .filter(|address| only.is_none_or(|only| only.is_ipv4() == address.is_ipv4()))
            // A link's own address needs the name of the interface beside it.
            .filter(|address| !is_link_local(*address))
            .collect(),
    };
    addresses.sort_by_key(|address| match address {
        IpAddr::V4(address) if is_private(*address) => 0,
        IpAddr::V4(_) => 1,
        IpAddr::V6(_) => 2,
    });
    let mut shown: Vec<String> = addresses
        .into_iter()
        .map(|address| SocketAddr::new(address, port).to_string())
        .collect();
    if only.is_none_or(|only| only.is_unspecified()) {
        shown.push(format!("{name}.local:{port}"));
    }
    shown.dedup();
    shown
}

fn is_link_local(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => address.is_link_local(),
        IpAddr::V6(address) => address.is_unicast_link_local(),
    }
}

/// The computer's name without a domain, with only what a name in the network has.
pub fn host_name() -> String {
    #[cfg(unix)]
    let name = rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .into_owned();
    #[cfg(not(unix))]
    let name = std::env::var("COMPUTERNAME").unwrap_or_default();
    plain_name(&name)
}

fn plain_name(name: &str) -> String {
    let name = name.split('.').next().unwrap_or_default();
    let name: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(63)
        .collect();
    match name.trim_matches('-') {
        "" => "computer".into(),
        name => name.into(),
    }
}

/// What the user typed for another computer: a name or an address, with or without a port,
/// IPv6 with or without brackets.
pub fn parse(text: &str) -> io::Result<(String, u16)> {
    let text = text.trim();
    let wrong = || io::Error::other(format!("{text:?} is no name or address of a computer"));
    let port = |port: &str| port.parse::<u16>().ok().filter(|port| *port != 0);
    if let Some(rest) = text.strip_prefix('[') {
        let (host, rest) = rest.split_once(']').ok_or_else(wrong)?;
        host.parse::<std::net::Ipv6Addr>().map_err(|_| wrong())?;
        let port = match rest {
            "" => PORT,
            rest => rest.strip_prefix(':').and_then(port).ok_or_else(wrong)?,
        };
        return Ok((host.into(), port));
    }
    if text.parse::<IpAddr>().is_ok() {
        return Ok((text.into(), PORT));
    }
    let (host, port) = match text.split_once(':') {
        Some((host, number)) => (host, port(number).ok_or_else(wrong)?),
        None => (text, PORT),
    };
    let known = |c: char| c.is_alphanumeric() || "-._".contains(c);
    if host.is_empty() || host.len() > 253 || host.starts_with('-') || !host.chars().all(known) {
        return Err(wrong());
    }
    Ok((host.into(), port))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(address: &str, bits: u8) -> Interface {
        Interface {
            address: address.parse().unwrap(),
            bits,
        }
    }

    #[test]
    fn what_a_builder_is_refused() {
        let all = [
            at("192.168.1.7", 24),
            at("93.184.1.2", 22),
            at("100.70.0.1", 10),
            at("2001:db8::1", 64),
        ];
        let refused: Vec<String> = refused(&all).iter().map(ToString::to_string).collect();
        assert_eq!(
            refused,
            [
                "93.184.0.0/22",
                "93.184.1.2/32",
                "100.70.0.1/32",
                "192.168.1.7/32"
            ]
        );
    }

    #[test]
    fn private_addresses_are_shown_first() {
        let all = [
            at("2001:db8::1", 64),
            at("fe80::1", 64),
            at("93.184.1.2", 22),
            at("10.0.0.7", 24),
        ];
        assert_eq!(
            shown(&all, "desk", 24642, None),
            [
                "10.0.0.7:24642",
                "93.184.1.2:24642",
                "[2001:db8::1]:24642",
                "desk.local:24642"
            ]
        );
        let only = Some("10.0.0.7".parse().unwrap());
        assert_eq!(shown(&all, "desk", 1, only), ["10.0.0.7:1"]);
    }

    #[test]
    fn a_name_without_its_domain() {
        assert_eq!(plain_name("desk.example.org"), "desk");
        assert_eq!(plain_name("my_pc"), "mypc");
        assert_eq!(plain_name(""), "computer");
    }

    #[test]
    fn what_was_typed() {
        for (text, host, port) in [
            ("desk", "desk", PORT),
            ("desk.local:80", "desk.local", 80),
            ("10.0.0.5", "10.0.0.5", PORT),
            ("10.0.0.5:1234", "10.0.0.5", 1234),
            ("fe80::1", "fe80::1", PORT),
            ("[2001:db8::1]", "2001:db8::1", PORT),
            ("[2001:db8::1]:9", "2001:db8::1", 9),
        ] {
            assert_eq!(parse(text).unwrap(), (host.to_owned(), port), "{text}");
        }
        for text in [
            "", "a b", "desk:0", "desk:x", "[desk]", "[::1]x", "-a", "a/b", "a:1:2",
        ] {
            assert!(parse(text).is_err(), "{text:?}");
        }
    }
}
