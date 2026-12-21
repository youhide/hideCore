//! The ports the containers publish, kept up to date from Docker's events.
//!
//! The Mac forwards each one on the same number. A container's summary says
//! where a port is bound (`0.0.0.0` for `-p 8080:80` as for
//! `-p 0.0.0.0:8080:80`); only its configuration says whether the address was
//! asked for, which decides whether the Mac listens on every interface.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use bollard::Docker;
use bollard::models::PortBinding;
use bollard::query_parameters::{EventsOptions, ListContainersOptions};
use futures_util::StreamExt;
use hidecore_core::guest::{Exposure, Protocol, PublishedPort};
use tokio::sync::watch;

use crate::environment;

/// Starts watching; the receiver always holds the current ports.
pub fn watch() -> watch::Receiver<Vec<PublishedPort>> {
    let (sender, receiver) = watch::channel(Vec::new());
    tokio::spawn(follow(sender));
    receiver
}

/// Follows Docker's events for as long as the agent runs, reconnecting
/// whenever the engine restarts.
async fn follow(ports: watch::Sender<Vec<PublishedPort>>) {
    let socket = environment::docker_socket();
    loop {
        if let Err(error) = follow_engine(&socket.to_string_lossy(), &ports).await {
            // The engine is starting or restarting: no ports until it is back.
            ports.send_if_modified(|current| {
                let had = !current.is_empty();
                current.clear();
                had
            });
            if !error.is_empty() {
                log!("ports: {error}");
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// One engine's life: the ports now, then again after every container event.
/// Returns an empty error while the engine is not up yet.
async fn follow_engine(
    socket: &str,
    ports: &watch::Sender<Vec<PublishedPort>>,
) -> Result<(), String> {
    if !std::path::Path::new(socket).exists() {
        return Err(String::new());
    }
    let docker = Docker::connect_with_unix(socket, 30, bollard::API_DEFAULT_VERSION)
        .map_err(|error| error.to_string())?;
    if docker.ping().await.is_err() {
        return Err(String::new());
    }
    let options = EventsOptions {
        filters: Some(HashMap::from([(
            "type".to_owned(),
            vec!["container".to_owned()],
        )])),
        ..EventsOptions::default()
    };
    // Subscribe first, then read: a change between the two is not missed.
    let mut events = docker.events(Some(options));
    refresh(&docker, ports).await?;
    while let Some(event) = events.next().await {
        let event = event.map_err(|error| error.to_string())?;
        if matches!(
            event.action.as_deref(),
            Some("start" | "die" | "stop" | "kill" | "pause" | "unpause" | "destroy")
        ) {
            refresh(&docker, ports).await?;
        }
    }
    Err("Docker's event stream ended".into())
}

async fn refresh(docker: &Docker, ports: &watch::Sender<Vec<PublishedPort>>) -> Result<(), String> {
    let containers = docker
        .list_containers(Some(ListContainersOptions::default()))
        .await
        .map_err(|error| error.to_string())?;
    let mut found = BTreeSet::new();
    for summary in containers {
        let Some(id) = summary.id else { continue };
        // A container may be gone between the list and its inspection.
        let Ok(container) = docker.inspect_container(&id, None).await else {
            continue;
        };
        let asked = container
            .host_config
            .and_then(|config| config.port_bindings);
        let bound = container
            .network_settings
            .and_then(|settings| settings.ports);
        if let Some(bound) = bound {
            found.extend(published(&bound, asked.as_ref()));
        }
    }
    let found: Vec<PublishedPort> = found.into_iter().collect();
    ports.send_if_modified(|current| {
        if *current == found {
            return false;
        }
        log!("published ports: {}", describe(&found));
        *current = found;
        true
    });
    Ok(())
}

type PortMap = HashMap<String, Option<Vec<PortBinding>>>;

/// The ports of one container: those Docker bound (`bound`, keyed
/// `80/tcp`), exposed as the configuration (`asked`) wants.
fn published(bound: &PortMap, asked: Option<&PortMap>) -> Vec<PublishedPort> {
    let mut ports = Vec::new();
    for (key, bindings) in bound {
        let protocol = match key.rsplit_once('/').map(|(_, protocol)| protocol) {
            Some("tcp") => Protocol::Tcp,
            Some("udp") => Protocol::Udp,
            _ => continue,
        };
        // Everywhere only if an address that is not loopback was asked for.
        let everywhere = asked
            .and_then(|asked| asked.get(key))
            .and_then(Option::as_ref)
            .is_some_and(|bindings| {
                bindings.iter().any(|binding| {
                    binding
                        .host_ip
                        .as_deref()
                        .is_some_and(|ip| !ip.is_empty() && !is_loopback(ip))
                })
            });
        for binding in bindings.iter().flatten() {
            if let Some(port) = binding
                .host_port
                .as_deref()
                .and_then(|port| port.parse().ok())
            {
                ports.push(PublishedPort {
                    port,
                    protocol,
                    exposure: if everywhere {
                        Exposure::Everywhere
                    } else {
                        Exposure::Loopback
                    },
                });
            }
        }
    }
    ports
}

fn is_loopback(ip: &str) -> bool {
    ip.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

fn describe(ports: &[PublishedPort]) -> String {
    if ports.is_empty() {
        return "none".into();
    }
    ports
        .iter()
        .map(|port| {
            format!(
                "{}/{}{}",
                port.port,
                match port.protocol {
                    Protocol::Tcp => "tcp",
                    Protocol::Udp => "udp",
                },
                match port.exposure {
                    Exposure::Loopback => "",
                    Exposure::Everywhere => " (every interface)",
                }
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(ip: &str, port: &str) -> PortBinding {
        PortBinding {
            host_ip: Some(ip.into()),
            host_port: Some(port.into()),
        }
    }

    #[test]
    fn exposure_follows_what_was_asked() {
        // -p 8080:80 and -p 0.0.0.0:9090:90 and -p 127.0.0.1:7070:70/udp
        let bound = PortMap::from([
            (
                "80/tcp".into(),
                Some(vec![binding("0.0.0.0", "8080"), binding("::", "8080")]),
            ),
            ("90/tcp".into(), Some(vec![binding("0.0.0.0", "9090")])),
            ("70/udp".into(), Some(vec![binding("127.0.0.1", "7070")])),
            // Exposed but not published.
            ("443/tcp".into(), None),
        ]);
        let asked = PortMap::from([
            ("80/tcp".into(), Some(vec![binding("", "8080")])),
            ("90/tcp".into(), Some(vec![binding("0.0.0.0", "9090")])),
            ("70/udp".into(), Some(vec![binding("127.0.0.1", "7070")])),
        ]);
        let found: BTreeSet<_> = published(&bound, Some(&asked)).into_iter().collect();
        assert_eq!(
            found.into_iter().collect::<Vec<_>>(),
            vec![
                PublishedPort {
                    port: 7070,
                    protocol: Protocol::Udp,
                    exposure: Exposure::Loopback
                },
                PublishedPort {
                    port: 8080,
                    protocol: Protocol::Tcp,
                    exposure: Exposure::Loopback
                },
                PublishedPort {
                    port: 9090,
                    protocol: Protocol::Tcp,
                    exposure: Exposure::Everywhere
                },
            ]
        );
    }
}
