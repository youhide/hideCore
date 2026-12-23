//! Docker's networks: making one, and who is in it.

use std::io;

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
        request["IPAM"] = json!({ "Config": [{ "Subnet": subnet }] });
    }
    let made = post(engine, "/networks/create", &request)?;
    Ok(text(&made["Id"]))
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
