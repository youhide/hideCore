//! The running containers and the ports they publish, kept up to date from
//! Docker's events. The host counts the containers to know when the VM is
//! idle.
//!
//! The Mac forwards each one on the same number. A container's summary says
//! where a port is bound (`0.0.0.0` for `-p 8080:80` as for
//! `-p 0.0.0.0:8080:80`); only its configuration says whether the address was
//! asked for, which decides whether the Mac listens on every interface.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use bollard::Docker;
use bollard::models::PortBinding;
use bollard::query_parameters::{EventsOptions, InspectImageOptions, ListContainersOptions};
use futures_util::StreamExt;
use hidecore_core::domains::{PROJECT_LABEL, Site};
use hidecore_core::guest::{Exposure, Protocol, PublishedPort};
use hidecore_core::kubernetes::{NAMESPACE_LABEL, POD_LABEL, is_system};
use hidecore_guest::containers;
use tokio::sync::watch;

use crate::replaced::Mounted;
use crate::{environment, init};

/// What runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Running {
    /// Whether Docker answers.
    pub docker: bool,
    pub containers: u32,
    pub ports: Vec<PublishedPort>,
    /// The host folders and files the containers bind-mount, within the
    /// shares: the Mac watches them for changes (ADR 0015).
    pub mounts: Vec<String>,
    /// The same, by container.
    pub mounted: Vec<Mounted>,
    /// The containers themselves, for their names. Not those of pods.
    pub sites: Vec<Site>,
    /// The pods of the user's.
    pub pods: u32,
    /// The containers of Kubernetes' own pods.
    pub system: u32,
}

/// Starts watching; the receiver always holds what runs now.
pub fn watch() -> watch::Receiver<Running> {
    let (sender, receiver) = watch::channel(Running::default());
    tokio::spawn(follow(sender));
    receiver
}

/// Follows Docker's events for as long as the agent runs, reconnecting
/// whenever the engine restarts.
async fn follow(running: watch::Sender<Running>) {
    let socket = environment::docker_socket();
    let shares: Vec<String> = init::boot_config()
        .map(|config| config.shares)
        .unwrap_or_default()
        .into_iter()
        .map(|share| share.path)
        .collect();
    loop {
        if let Err(error) = follow_engine(&socket.to_string_lossy(), &shares, &running).await {
            // The engine is starting or restarting: nothing runs until it is
            // back.
            running.send_if_modified(|current| {
                let had = *current != Running::default();
                *current = Running::default();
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
    shares: &[String],
    running: &watch::Sender<Running>,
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
    refresh(&docker, shares, running).await?;
    while let Some(event) = events.next().await {
        let event = event.map_err(|error| error.to_string())?;
        if matches!(
            event.action.as_deref(),
            Some("start" | "die" | "stop" | "kill" | "pause" | "unpause" | "destroy" | "rename")
        ) {
            refresh(&docker, shares, running).await?;
        }
    }
    Err("Docker's event stream ended".into())
}

async fn refresh(
    docker: &Docker,
    shares: &[String],
    running: &watch::Sender<Running>,
) -> Result<(), String> {
    let containers = docker
        .list_containers(Some(ListContainersOptions::default()))
        .await
        .map_err(|error| error.to_string())?;
    let count = u32::try_from(containers.len()).unwrap_or(u32::MAX);
    let mut found = BTreeSet::new();
    let mut mounts = BTreeSet::new();
    let mut mounted = Vec::new();
    let mut sites = Vec::new();
    let (mut pods, mut system) = (BTreeSet::new(), 0);
    for summary in containers {
        let Some(id) = summary.id else { continue };
        // A container may be gone between the list and its inspection.
        let Ok(container) = docker.inspect_container(&id, None).await else {
            continue;
        };
        let labels = container.config.as_ref();
        let labels = labels.and_then(|config| config.labels.as_ref());
        let label = |name| labels.and_then(|labels| labels.get(name)).cloned();
        let pod = label(POD_LABEL);
        let image = match &container.image {
            Some(image) if labels.is_some_and(|labels| labels.contains_key(PROJECT_LABEL)) => {
                labels_of(docker, image).await
            }
            _ => HashMap::new(),
        };
        let created = summary.created.unwrap_or(0);
        if let Some(pod) = pod {
            if is_system(&label(NAMESPACE_LABEL).unwrap_or_default()) {
                system += 1;
            } else {
                pods.insert(pod);
            }
        } else {
            sites.push(containers::site(&container, created, &image));
        }
        let pid = container.state.and_then(|state| state.pid);
        for mount in container.mounts.unwrap_or_default() {
            if mount.typ.as_deref() == Some("bind")
                && let Some(source) = mount.source
                && within(&source, shares)
            {
                if let (Some(pid), Some(target)) = (pid, mount.destination) {
                    mounted.push(Mounted {
                        source: source.clone(),
                        target,
                        pid,
                    });
                }
                mounts.insert(source);
            }
        }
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
    sites.sort_by(|one, other| one.id.cmp(&other.id));
    let found = Running {
        docker: true,
        containers: count,
        ports: found.into_iter().collect(),
        mounts: mounts.into_iter().collect(),
        mounted,
        sites,
        pods: u32::try_from(pods.len()).unwrap_or(u32::MAX),
        system,
    };
    running.send_if_modified(|current| {
        if *current == found {
            return false;
        }
        if current.ports != found.ports {
            log!("published ports: {}", describe(&found.ports));
        }
        *current = found;
        true
    });
    Ok(())
}

/// The labels of an image. None for one that is gone.
async fn labels_of(docker: &Docker, image: &str) -> HashMap<String, String> {
    let image = docker
        .inspect_image(image, None::<InspectImageOptions>)
        .await;
    let config = image.ok().and_then(|image| image.config);
    config.and_then(|config| config.labels).unwrap_or_default()
}

/// Whether `path` is one of the shares or inside one.
fn within(path: &str, shares: &[String]) -> bool {
    shares.iter().any(|share| {
        let share = share.trim_end_matches('/');
        path == share
            || path
                .strip_prefix(share)
                .is_some_and(|rest| rest.starts_with('/'))
    })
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

    #[test]
    fn mounts_within_the_shares() {
        let shares = ["/Users".to_owned(), "/tmp/".to_owned()];
        assert!(within("/Users/someone/project", &shares));
        assert!(within("/tmp", &shares));
        assert!(!within("/Users2/x", &shares));
        assert!(!within("/var/run/docker.sock", &shares));
    }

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
