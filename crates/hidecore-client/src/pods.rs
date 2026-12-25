//! What runs in Kubernetes, as the lists of pods and services have it (ADR 0038).

use std::cmp::Ordering;

use hidecore_core::kubernetes::{Level, NAME, Owner, Pod, PodContainer, Service, ServicePort};

use crate::live::Snapshot;
use crate::show::{Mood, finds, natural, sort};

/// A column to order pods by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PodColumn {
    Name,
    State,
    Namespace,
    Restarts,
    Created,
}

pub fn mood(pod: &Pod) -> Mood {
    match pod.level {
        Level::Running => Mood::Good,
        Level::Waiting => Mood::Going,
        Level::Done => Mood::Quiet,
        Level::Failing => Mood::Bad,
    }
}

/// The pods `filter` finds, in the order of `column`: the user's, and after them those that
/// are Kubernetes' own.
pub fn pods(snapshot: &Snapshot, filter: &str, column: PodColumn, descending: bool) -> Vec<Pod> {
    let mut shown: Vec<_> = snapshot
        .cluster
        .pods
        .iter()
        .filter(|pod| {
            let mut texts = vec![pod.name.clone(), pod.namespace.clone(), pod.state.clone()];
            texts.extend(pod.containers.iter().map(|one| one.image.clone()));
            finds(filter, &texts)
        })
        .cloned()
        .collect();
    let rank = |pod: &Pod| match pod.level {
        Level::Failing => 0,
        Level::Waiting => 1,
        Level::Running => 2,
        Level::Done => 3,
    };
    sort(
        &mut shown,
        descending,
        |one, other| match column {
            PodColumn::Name => Ordering::Equal,
            // What needs a look first.
            PodColumn::State => rank(one).cmp(&rank(other)),
            PodColumn::Namespace => natural(&one.namespace, &other.namespace),
            PodColumn::Restarts => other.restarts.cmp(&one.restarts),
            PodColumn::Created => other.created.cmp(&one.created),
        },
        |one, other| {
            natural(&one.name, &other.name).then_with(|| natural(&one.namespace, &other.namespace))
        },
    );
    shown.sort_by_key(|pod| pod.system);
    shown
}

/// A column to order services by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceColumn {
    Name,
    Kind,
    Ports,
    Namespace,
    Created,
}

/// The same for the services.
pub fn services(
    snapshot: &Snapshot,
    filter: &str,
    column: ServiceColumn,
    descending: bool,
) -> Vec<Service> {
    let mut shown: Vec<_> = snapshot
        .cluster
        .services
        .iter()
        .filter(|one| {
            let own = [one.name.clone(), one.namespace.clone(), one.kind.clone()];
            finds(filter, &[&own[..], &[ports(one)]].concat())
        })
        .cloned()
        .collect();
    let first = |one: &Service| one.ports.first().map(|port| port.port);
    sort(
        &mut shown,
        descending,
        |one, other| match column {
            ServiceColumn::Name => Ordering::Equal,
            ServiceColumn::Kind => one.kind.cmp(&other.kind),
            ServiceColumn::Ports => {
                (first(one).is_none(), first(one)).cmp(&(first(other).is_none(), first(other)))
            }
            ServiceColumn::Namespace => natural(&one.namespace, &other.namespace),
            ServiceColumn::Created => other.created.cmp(&one.created),
        },
        |one, other| {
            natural(&one.name, &other.name).then_with(|| natural(&one.namespace, &other.namespace))
        },
    );
    shown.sort_by_key(|service| service.system);
    shown
}

/// `80, 53/udp`.
pub fn ports(service: &Service) -> String {
    let ports: Vec<_> = service.ports.iter().map(port).collect();
    ports.join(", ")
}

pub fn port(port: &ServicePort) -> String {
    match port.protocol.as_str() {
        "TCP" => port.port.to_string(),
        other => format!("{}/{}", port.port, other.to_lowercase()),
    }
}

/// How a container of a pod is, in a word.
pub fn container_state(container: &PodContainer) -> &'static str {
    match (container.running, container.ready) {
        (true, true) => "running",
        (true, false) => "running, not ready",
        (false, _) => "not running",
    }
}

/// The container that a shell in the pod opens in: the first that runs.
pub fn main_container(pod: &Pod) -> Option<&PodContainer> {
    let mut all = pod.containers.iter();
    all.find(|one| one.running && one.id.is_some())
}

/// What deleting a pod does, before it is done.
pub fn before_delete(pod: &Pod) -> String {
    let next = match &pod.owner {
        Some(Owner { kind, name }) if kind == "Job" => {
            format!("The job {name} starts another one if it was not done yet.")
        }
        Some(Owner { kind, name }) => {
            format!(
                "A new one is made in its place by the {} {name}.",
                spaced(kind)
            )
        }
        None => "Nothing makes another one in its place.".to_owned(),
    };
    format!("{next} What it wrote outside of its volumes is gone.")
}

/// `ReplicaSet` as `replica set`.
pub fn spaced(kind: &str) -> String {
    let mut words = String::new();
    for letter in kind.chars() {
        if letter.is_uppercase() && !words.is_empty() {
            words.push(' ');
        }
        words.extend(letter.to_lowercase());
    }
    words
}

/// How to reach a service from this computer: a port of it here, and the command that has it
/// answer there for as long as it runs. Nothing for what the command cannot do.
pub fn ways(service: &Service) -> Vec<(u16, String)> {
    // The API gives no other names, and a shell reads these.
    let is_plain = |name: &str| {
        let mut letters = name.chars();
        !name.is_empty()
            && !name.starts_with('-')
            && letters.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
    };
    if !is_plain(&service.name) || !is_plain(&service.namespace) || service.kind == "ExternalName" {
        return Vec::new();
    }
    let tcp = service.ports.iter().filter(|port| port.protocol == "TCP");
    tcp.map(|port| {
        // The user may not listen on the first thousand.
        let here = match port.port {
            low @ ..1024 => 8000 + low,
            port => port,
        };
        let command = format!(
            "kubectl --context {NAME} -n {} port-forward service/{} {here}:{}",
            service.namespace, service.name, port.port
        );
        (here, command)
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use hidecore_core::kubernetes::Contents;

    use super::*;

    fn pod(name: &str, namespace: &str, level: Level) -> Pod {
        Pod {
            id: format!("{namespace}/{name}"),
            namespace: namespace.into(),
            name: name.into(),
            state: "Running".into(),
            level,
            why: None,
            system: namespace == "kube-system",
            restarts: 0,
            created: 0,
            owner: None,
            containers: vec![PodContainer {
                name: "web".into(),
                image: "nginx".into(),
                id: Some("a1".into()),
                running: true,
                ready: true,
            }],
        }
    }

    fn service(name: &str, ports: &[(u16, &str)]) -> Service {
        Service {
            id: name.into(),
            namespace: "default".into(),
            name: name.into(),
            kind: "ClusterIP".into(),
            system: false,
            address: Some("10.43.0.9".into()),
            ports: ports
                .iter()
                .map(|(port, protocol)| ServicePort {
                    name: None,
                    port: *port,
                    protocol: (*protocol).into(),
                    node_port: None,
                })
                .collect(),
            created: 0,
        }
    }

    #[test]
    fn those_of_kubernetes_come_after_the_user_s() {
        let snapshot = Snapshot {
            cluster: Arc::new(Contents {
                pods: vec![
                    pod("coredns", "kube-system", Level::Failing),
                    pod("web-10", "default", Level::Running),
                    pod("web-2", "default", Level::Failing),
                ],
                ..Contents::default()
            }),
            ..Snapshot::default()
        };
        let names = |filter: &str, column, descending| {
            let pods = pods(&snapshot, filter, column, descending);
            pods.into_iter().map(|pod| pod.name).collect::<Vec<_>>()
        };
        assert_eq!(
            names("", PodColumn::Name, false),
            ["web-2", "web-10", "coredns"]
        );
        assert_eq!(
            names("", PodColumn::Name, true),
            ["web-10", "web-2", "coredns"]
        );
        assert_eq!(
            names("", PodColumn::State, false),
            ["web-2", "web-10", "coredns"]
        );
        assert_eq!(names("kube nginx", PodColumn::Name, false), ["coredns"]);
    }

    #[test]
    fn a_service_is_reached_by_a_port_that_the_user_may_have() {
        let one = service("web", &[(80, "TCP"), (53, "UDP"), (8443, "TCP")]);
        assert_eq!(ports(&one), "80, 53/udp, 8443");
        let forward = "kubectl --context hidecore -n default port-forward service/web";
        assert_eq!(
            ways(&one),
            [
                (8080, format!("{forward} 8080:80")),
                (8443, format!("{forward} 8443:8443")),
            ]
        );
        for name in ["", "-x", "a;b", "$(x)", "a b", "a\nb"] {
            assert!(ways(&service(name, &[(80, "TCP")])).is_empty(), "{name:?}");
        }
        let outside = Service {
            kind: "ExternalName".into(),
            ..service("db", &[(80, "TCP")])
        };
        assert!(ways(&outside).is_empty());
    }

    #[test]
    fn who_makes_another_one_is_said() {
        let of = |kind: &str| {
            let owner = Some(Owner {
                kind: kind.into(),
                name: "web".into(),
            });
            before_delete(&Pod {
                owner,
                ..pod("web-2", "default", Level::Running)
            })
        };
        assert!(
            of("StatefulSet")
                .starts_with("A new one is made in its place by the stateful set web.")
        );
        assert!(of("Job").starts_with("The job web starts another one if"));
        let alone = before_delete(&pod("web-2", "default", Level::Running));
        assert!(alone.starts_with("Nothing makes another one"));
    }
}
