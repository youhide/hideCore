//! What hideCore needs of a container to give its pages a name (ADR 0021),
//! and the way to them.

use std::collections::HashMap;
use std::io;
use std::net::IpAddr;
use std::path::Path;
use std::time::{Duration, SystemTime};

use bollard::Docker;
use bollard::models::{ContainerInspectResponse, RestartPolicyNameEnum};
use hidecore_core::domains::{PORT_LABEL, PROJECT_LABEL, Site, is_in_project};
use tokio::net::TcpStream;

use crate::containerd::rfc3339;

/// A container on a bridge answers at once, or refuses. One that is paused
/// does neither.
const TIMEOUT: Duration = Duration::from_secs(5);

/// How long after a container starts its program may take to listen, before
/// that is a problem to tell the user.
const STARTING: Duration = Duration::from_secs(10);

/// A container that runs, as far as its names go. `created` is from the list,
/// where Docker says it as a number, and `image` has the labels of its image.
pub fn site(
    container: &ContainerInspectResponse,
    created: i64,
    image: &HashMap<String, String>,
) -> Site {
    let config = container.config.as_ref();
    let labels = config.and_then(|config| config.labels.as_ref());
    let label = |name: &str| labels.and_then(|labels| labels.get(name)).cloned();
    let own = is_in_project(
        |name| labels?.get(name).map(String::as_str),
        |name| image.get(name).map(String::as_str),
    );
    let of_project = |name: &str| label(name).filter(|_| own);
    let exposed = config.and_then(|config| config.exposed_ports.as_ref());
    let published = container
        .network_settings
        .as_ref()
        .and_then(|settings| settings.ports.as_ref());
    let mut ports: Vec<u16> = exposed
        .into_iter()
        .flatten()
        .chain(published.into_iter().flat_map(|ports| ports.keys()))
        .filter_map(|port| port.strip_suffix("/tcp")?.parse().ok())
        .collect();
    ports.sort_unstable();
    ports.dedup();
    let restart = container
        .host_config
        .as_ref()
        .and_then(|config| config.restart_policy.as_ref()?.name);
    Site {
        id: container.id.clone().unwrap_or_default(),
        name: container
            .name
            .as_deref()
            .unwrap_or_default()
            .trim_start_matches('/')
            .to_owned(),
        project: of_project(PROJECT_LABEL),
        service: of_project("com.docker.compose.service"),
        created,
        ports,
        label: label(PORT_LABEL),
        returns: matches!(
            restart,
            Some(RestartPolicyNameEnum::ALWAYS | RestartPolicyNameEnum::UNLESS_STOPPED)
        ),
        machine: None,
        namespace: None,
    }
}

/// Connects to a port of a container on its own address, as its neighbors do.
/// The error is for the user.
pub async fn connect(docker: &Path, id: &str, port: u16) -> io::Result<TcpStream> {
    let docker =
        Docker::connect_with_unix(&docker.to_string_lossy(), 30, bollard::API_DEFAULT_VERSION)
            .map_err(io::Error::other)?;
    let (address, started) = address(&docker, id).await?;
    let stream = loop {
        let connected = tokio::time::timeout(TIMEOUT, TcpStream::connect((address, port))).await;
        match connected {
            // Both are UTC, so their order is that of the text.
            Ok(Err(error))
                if error.kind() == io::ErrorKind::ConnectionRefused
                    && started > rfc3339(SystemTime::now() - STARTING) =>
            {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            connected => break connected,
        }
    };
    let stream = match stream {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) if error.kind() == io::ErrorKind::ConnectionRefused => {
            return Err(io::Error::other(format!(
                "nothing listens on port {port}. It may still be starting, or listen only on \
                 127.0.0.1 inside the container: it has to be 0.0.0.0"
            )));
        }
        Ok(Err(error)) => return Err(error),
        Err(_) => return Err(io::Error::other("it does not answer")),
    };
    stream.set_nodelay(true)?;
    Ok(stream)
}

/// Where a container is, and since when it runs.
async fn address(docker: &Docker, id: &str) -> io::Result<(IpAddr, String)> {
    let mut id = id.to_owned();
    let mut started = None;
    // One in another's network has no address of its own.
    for _ in 0..4 {
        let container = docker
            .inspect_container(&id, None)
            .await
            .map_err(io::Error::other)?;
        // That of the container itself, not of the one it shares with.
        let started = started.get_or_insert_with(|| {
            let state = container.state.and_then(|state| state.started_at);
            state.unwrap_or_default()
        });
        let mode = container
            .host_config
            .and_then(|config| config.network_mode)
            .unwrap_or_default();
        if mode == "host" {
            return Ok((IpAddr::from([127, 0, 0, 1]), started.clone()));
        }
        if let Some(other) = mode.strip_prefix("container:") {
            other.clone_into(&mut id);
            continue;
        }
        let networks = container
            .network_settings
            .and_then(|settings| settings.networks)
            .unwrap_or_default();
        let mut addresses: Vec<IpAddr> = networks
            .into_values()
            .flat_map(|network| [network.ip_address, network.global_ipv6_address])
            .filter_map(|address| address?.parse().ok())
            .collect();
        // IPv4 before IPv6, and always the same one.
        addresses.sort_unstable();
        return addresses
            .first()
            .map(|address| (*address, started.clone()))
            .ok_or_else(|| io::Error::other("it is in no network"));
    }
    Err(io::Error::other("it is in the network of too many others"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_container_of_a_project() {
        let container: ContainerInspectResponse = serde_json::from_value(serde_json::json!({
            "Id": "abc",
            "Name": "/shop-web-1",
            "Config": {
                "Labels": {
                    "com.docker.compose.project": "shop",
                    "com.docker.compose.service": "web",
                    "hidecore.http.port": "3000",
                },
                "ExposedPorts": { "3000/tcp": {}, "53/udp": {} },
            },
            "HostConfig": { "RestartPolicy": { "Name": "unless-stopped" } },
            "NetworkSettings": {
                "Ports": { "9229/tcp": [{ "HostIp": "", "HostPort": "9229" }], "3000/tcp": null },
            },
        }))
        .unwrap();
        // Its image has the same labels: they say nothing of the container.
        let image = container.config.clone().unwrap().labels.unwrap();
        let stranger = site(&container, 7, &image);
        assert_eq!((stranger.project, stranger.service), (None, None));
        assert_eq!(
            site(&container, 7, &HashMap::new()),
            Site {
                id: "abc".into(),
                name: "shop-web-1".into(),
                project: Some("shop".into()),
                service: Some("web".into()),
                created: 7,
                ports: vec![3000, 9229],
                label: Some("3000".into()),
                returns: true,
                machine: None,
                namespace: None,
            }
        );
    }
}
