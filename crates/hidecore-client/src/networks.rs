//! Docker's networks: making one, and who is in it.

use std::io;
use std::net::IpAddr;

use serde_json::{Value, json};

use crate::docker::{Engine, Payload, text};

/// A network to be made. Its containers find each other by name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewNetwork {
    pub name: String,
    /// Such as `10.20.0.0/24`. Without one, Docker chooses it.
    pub subnet: Option<String>,
    /// Whether its containers reach nothing outside of it.
    pub internal: bool,
}

/// Makes it, and returns its ID.
pub fn create(engine: &Engine, new: &NewNetwork) -> io::Result<String> {
    let mut request = json!({ "Name": new.name, "Internal": new.internal });
    if let Some(subnet) = &new.subnet {
        // Docker's own words about a wrong one are about its JSON.
        let address = address(subnet).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{subnet} is not a subnet, such as 10.20.0.0/24"),
            )
        })?;
        request["EnableIPv6"] = address.is_ipv6().into();
        request["IPAM"] = json!({ "Config": [{ "Subnet": subnet }] });
    }
    let made = post(engine, "/networks/create", &request)?;
    Ok(text(&made["Id"]))
}

/// The address of a subnet, if it is one.
fn address(subnet: &str) -> Option<IpAddr> {
    let (address, bits) = subnet.split_once('/')?;
    let address: IpAddr = address.parse().ok()?;
    let most = if address.is_ipv6() { 128 } else { 32 };
    let bits: u8 = bits.parse().ok()?;
    (bits <= most).then_some(address)
}

/// Puts a container in a network, running or not.
pub fn connect(engine: &Engine, network: &str, container: &str) -> io::Result<()> {
    let request = json!({ "Container": container });
    post(engine, &format!("/networks/{network}/connect"), &request).map(drop)
}

/// Takes a container out of a network.
pub fn disconnect(engine: &Engine, network: &str, container: &str) -> io::Result<()> {
    let request = json!({ "Container": container });
    post(engine, &format!("/networks/{network}/disconnect"), &request).map(drop)
}

fn post(engine: &Engine, path: &str, request: &Value) -> io::Result<Value> {
    engine.post(path, &[], Payload::Json(request))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subnet_is_an_address_and_its_bits() {
        for subnet in ["10.20.0.0/24", "fd00:1::/64", "10.20.0.5/32"] {
            assert!(address(subnet).is_some(), "{subnet}");
        }
        for wrong in [
            "",
            "10.20",
            "10.20.0.0",
            "10.20.0.0/",
            "10.20.0.0/33",
            "web/24",
        ] {
            assert!(address(wrong).is_none(), "{wrong}");
        }
    }
}
