//! What runs in Kubernetes, as the lists of pods and services have it (ADR 0038).

use std::cmp::Ordering;
use std::io::{ErrorKind, Read as _};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use hidecore_core::domains::{self, Place, Route};
use hidecore_core::guest::Protocol;
use hidecore_core::kubernetes::{
    Level, NAME, Owner, Pod, PodContainer, PortHere, Service, ServicePort,
};
use hidecore_core::model::{Lost, LostPort};

use crate::live::Snapshot;
use crate::show::{Mood, finds, natural, page_at, pages_of, sites, sort, why_lost};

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
            finds(filter, &[&own[..], &[ports(one, snapshot)]].concat())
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

/// The ports of a service that this computer has, or was to have.
pub fn ports_here<'a>(
    service: &'a Service,
    snapshot: &'a Snapshot,
) -> impl Iterator<Item = &'a PortHere> {
    let ports = snapshot.kubernetes.ports.iter();
    ports.filter(|port| port.service == service.id)
}

/// `80, 53/udp`, and `30080 → 80` or `80 → 80 (taken)` where this computer has one for it, as
/// the containers' are shown.
pub fn ports(service: &Service, snapshot: &Snapshot) -> String {
    let ports = each_port(service, snapshot).map(|(port, _)| port);
    ports.collect::<Vec<_>>().join(", ")
}

/// How many characters of ports the list has room for, beside an open pane too.
const ROOM: usize = 22;

/// The same for the list, which would cut a long one anywhere: whole ports as far as there is
/// room, and how many more there are. The ones that do not answer come first then.
pub fn some_ports(service: &Service, snapshot: &Snapshot) -> String {
    let all = ports(service, snapshot);
    if all.chars().count() <= ROOM {
        return all;
    }
    let mut each: Vec<_> = each_port(service, snapshot).collect();
    each.sort_by_key(|(_, lost)| !lost);
    let more = |left: usize| format!(" and {left} more");
    let mut text = String::new();
    for (at, (port, _)) in each.iter().enumerate() {
        let longer = match text.is_empty() {
            true => port.clone(),
            false => format!("{text}, {port}"),
        };
        let left = each.len() - at - 1;
        let is_long = longer.chars().count() + more(left).len() > ROOM;
        if is_long && !text.is_empty() {
            return text + &more(left + 1);
        }
        text = longer;
    }
    text
}

/// Each as the list has it, and whether it was to answer here and does not.
fn each_port(service: &Service, snapshot: &Snapshot) -> impl Iterator<Item = (String, bool)> {
    service.ports.iter().map(|one| {
        let is_it = |here: &&PortHere| here.port == one.port && is_for(here, one);
        let Some(here) = ports_here(service, snapshot).find(is_it) else {
            return (port(one), false);
        };
        let ports = format!("{} → {}", here.here, port(one));
        match here.lost {
            None => (ports, false),
            Some(Lost::Taken) => (format!("{ports} (taken)"), true),
            Some(_) => (format!("{ports} (closed)"), true),
        }
    })
}

fn is_for(here: &PortHere, port: &ServicePort) -> bool {
    match here.protocol {
        Protocol::Tcp => port.protocol == "TCP",
        Protocol::Udp => port.protocol == "UDP",
    }
}

/// Where a port of a service answers here, or why it does not, in a sentence.
pub fn answers(port: &PortHere) -> Result<String, String> {
    match &port.lost {
        None => Ok(match port.protocol {
            Protocol::Tcp => format!("localhost:{}", port.here),
            Protocol::Udp => format!("localhost:{}/udp", port.here),
        }),
        Some(why) => Err(why_lost(&LostPort {
            port: port.here,
            protocol: port.protocol,
            why: why.clone(),
        })),
    }
}

/// Whether something answers now where [`answers`] says. `None`: that cannot be known without
/// saying something to it.
///
/// hideCore takes every connection there, and ends one at once for which no pod is ready.
pub fn is_answered(port: &PortHere) -> Option<bool> {
    const OPENS: Duration = Duration::from_secs(1);
    let is_open = port.lost.is_none() && port.protocol == Protocol::Tcp;
    is_open.then(|| {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port.here));
        // Windows tries a closed port for two seconds: a connection that is not there in time is
        // no answer, unlike one on which nothing is said.
        let Ok(mut stream) = TcpStream::connect_timeout(&address, OPENS) else {
            return false;
        };
        let waits = stream.set_read_timeout(Some(OPENS));
        match waits.and_then(|()| stream.read(&mut [0])) {
            Ok(read) => read > 0,
            // Most wait for who came to say something.
            Err(error) => matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
        }
    })
}

/// What a browser finds at a port of a service. `None` where it does not answer, or speaks no
/// TCP.
pub fn page(port: &PortHere) -> Option<String> {
    let is_open = port.lost.is_none() && port.protocol == Protocol::Tcp;
    is_open.then(|| page_at(port.here, port.port))
}

/// Where a browser finds a service's pages by its name. `None` for one without any.
pub fn address(service: &Service, snapshot: &Snapshot) -> Option<String> {
    let (name, _) = named(service, snapshot)?;
    Some(domains::address(&name, snapshot.domains?))
}

/// The name of a service, and the port that it leads to. Without one it is a page that asks.
fn named(service: &Service, snapshot: &Snapshot) -> Option<(String, Option<u16>)> {
    let sites = sites(snapshot);
    let name = domains::name_of(&sites, &Place::Service(service.address.clone()?))?;
    let port = match domains::route(&sites, &name) {
        Route::To { port, .. } => Some(port),
        _ => None,
    };
    Some((name, port))
}

/// All that a browser can open of a service: by its name, and on its ports here.
pub fn pages(service: &Service, snapshot: &Snapshot) -> Vec<String> {
    let ports = ports_here(service, snapshot).filter_map(page);
    pages_of(address(service, snapshot), ports, snapshot)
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

/// How a port of a service comes to this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Way {
    /// It is the one that the service's name leads to.
    pub is_named: bool,
    /// Where it answers here for as long as the command runs.
    pub here: u16,
    pub command: String,
}

/// How to reach the TCP ports of a service that do not answer on this computer's `localhost` by
/// themselves. One that another program has is not offered again. Nothing for what the command
/// cannot do.
pub fn ways(service: &Service, snapshot: &Snapshot) -> Vec<Way> {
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
    let answers = |port: &ServicePort| {
        let mut here = ports_here(service, snapshot);
        here.any(|here| here.port == port.port && is_for(here, port) && here.lost.is_none())
    };
    let is_lost = |port: u16| {
        let mut here = ports_here(service, snapshot);
        here.any(|here| here.here == port && here.lost.is_some())
    };
    let named = snapshot.domains.and_then(|_| named(service, snapshot)?.1);
    let ports = service.ports.iter();
    let tcp = ports.filter(|port| port.protocol == "TCP" && !answers(port));
    tcp.map(|port| {
        // The user may not listen on the first thousand.
        let here = match port.port {
            low @ ..1024 => 8000 + low,
            port if is_lost(port) => port.checked_add(10_000).unwrap_or_else(|| port - 10_000),
            port => port,
        };
        let command = format!(
            "kubectl --context {NAME} -n {} port-forward service/{} {here}:{}",
            service.namespace, service.name, port.port
        );
        Way {
            is_named: named == Some(port.port),
            here,
            command,
        }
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
            pages: None,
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
        let nothing = Snapshot::default();
        assert_eq!(ports(&one, &nothing), "80, 53/udp, 8443");
        assert_eq!(some_ports(&one, &nothing), "80, 53/udp, 8443");
        let many = [8443, 9090, 9091, 9092, 9093].map(|port| (port, "TCP"));
        let many = service("many", &many);
        assert_eq!(some_ports(&many, &nothing), "8443, 9090 and 3 more");
        let forward = "kubectl --context hidecore -n default port-forward service/web";
        let way = |here, ports: &str| Way {
            is_named: false,
            here,
            command: format!("{forward} {ports}"),
        };
        assert_eq!(
            ways(&one, &nothing),
            [way(8080, "8080:80"), way(8443, "8443:8443")]
        );
        for name in ["", "-x", "a;b", "$(x)", "a b", "a\nb"] {
            let odd = service(name, &[(80, "TCP")]);
            assert!(ways(&odd, &nothing).is_empty(), "{name:?}");
        }
        let outside = Service {
            kind: "ExternalName".into(),
            ..service("db", &[(80, "TCP")])
        };
        assert!(ways(&outside, &nothing).is_empty());
    }

    #[test]
    fn a_service_answers_only_if_somebody_is_there() {
        use std::io::Write as _;
        use std::net::TcpListener;

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut port = PortHere {
            service: "web".into(),
            namespace: "default".into(),
            name: "web".into(),
            port: 80,
            here: listener.local_addr().unwrap().port(),
            protocol: Protocol::Tcp,
            lost: None,
        };
        std::thread::scope(|scope| {
            scope.spawn(|| {
                // Ends it at once, as hideCore does without a pod. Then one that waits for a
                // request, and one that speaks first.
                drop(listener.accept().unwrap());
                let (mut waits, _) = listener.accept().unwrap();
                let _ = waits.read(&mut [0]);
                let (mut speaks, _) = listener.accept().unwrap();
                speaks.write_all(b"220").unwrap();
            });
            assert_eq!(is_answered(&port), Some(false));
            assert_eq!(is_answered(&port), Some(true));
            assert_eq!(is_answered(&port), Some(true));
        });
        drop(listener);
        assert_eq!(is_answered(&port), Some(false));
        port.protocol = Protocol::Udp;
        assert_eq!(is_answered(&port), None);
        port.protocol = Protocol::Tcp;
        port.lost = Some(Lost::Taken);
        assert_eq!(is_answered(&port), None);
    }

    #[test]
    fn a_service_with_ports_here_says_where() {
        let one = service(
            "web",
            &[(80, "TCP"), (53, "UDP"), (8443, "TCP"), (9, "TCP")],
        );
        let here = |port, here, protocol, lost| PortHere {
            service: "web".into(),
            namespace: "default".into(),
            name: "web".into(),
            port,
            here,
            protocol,
            lost,
        };
        let mut snapshot = Snapshot::default();
        snapshot.kubernetes.ports = vec![
            here(80, 30080, Protocol::Tcp, None),
            here(53, 53, Protocol::Udp, Some(Lost::Kept)),
            here(8443, 8443, Protocol::Tcp, Some(Lost::Taken)),
            PortHere {
                service: "another".into(),
                ..here(9, 9, Protocol::Tcp, None)
            },
        ];
        let said = "30080 → 80, 53 → 53/udp (closed), 8443 → 8443 (taken), 9";
        assert_eq!(ports(&one, &snapshot), said);
        let some = "53 → 53/udp (closed) and 3 more";
        assert_eq!(some_ports(&one, &snapshot), some);
        let mut pages = ports_here(&one, &snapshot).map(page);
        assert_eq!(pages.next().unwrap().unwrap(), "http://localhost:30080");
        assert!(pages.all(|page| page.is_none()));
        let answers: Vec<_> = ports_here(&one, &snapshot).map(answers).collect();
        assert_eq!(answers[0], Ok("localhost:30080".into()));
        assert!(answers[1].as_ref().unwrap_err().contains("port 53/udp"));
        assert!(answers[2].as_ref().unwrap_err().contains("is taken"));
        // The command is for what does not answer by itself.
        let ways = ways(&one, &snapshot).into_iter().map(|way| way.here);
        assert_eq!(ways.collect::<Vec<_>>(), [18443, 8009]);
    }

    #[test]
    fn a_service_has_a_page_by_its_name() {
        let web = service("web", &[(80, "TCP"), (5432, "TCP")]);
        let several = Service {
            address: Some("10.43.0.8".into()),
            ..service("several", &[(3000, "TCP"), (3001, "TCP")])
        };
        let mut snapshot = Snapshot {
            cluster: Arc::new(Contents {
                known: true,
                services: vec![web.clone(), several.clone()],
                ..Contents::default()
            }),
            domains: Some(7080),
            ..Snapshot::default()
        };
        let page = "http://web.default.k8s.hidecore.localhost:7080";
        assert_eq!(address(&web, &snapshot).as_deref(), Some(page));
        assert_eq!(pages(&web, &snapshot), [page]);
        let named = |one, snapshot: &_| -> Vec<_> {
            let ways = ways(one, snapshot).into_iter();
            ways.map(|way| (way.here, way.is_named)).collect()
        };
        assert_eq!(named(&web, &snapshot), [(8080, true), (5432, false)]);
        assert!(address(&several, &snapshot).unwrap().contains("//several."));
        assert_eq!(named(&several, &snapshot), [(3000, false), (3001, false)]);
        snapshot.domains = None;
        assert_eq!(address(&web, &snapshot), None);
        assert_eq!(named(&web, &snapshot), [(8080, false), (5432, false)]);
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
