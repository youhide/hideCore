//! The ports of services on this computer (ADR 0038): a load balancer has its own ports here,
//! and any other service the ones that each node has for it. [`crate::ports`] listens on them,
//! on the loopback only, and this says which there are, and to the cluster that a load
//! balancer has an address. And their names, which [`crate::web`] answers.

use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use hidecore_core::domains;
use hidecore_core::guest::Protocol;
use hidecore_core::kubernetes::{PortHere, State};
use hyper::{Method, StatusCode};
use serde_json::{Value, json};
use tokio::sync::watch;

use super::{
    Api, Cluster, List, Named, Service, Way, each, goes, is_on, path_to, refusal, service, text,
};
use crate::engine::{Backend, Engine, Services};

/// How long after the API did not answer it is asked again.
const AGAIN: Duration = Duration::from_secs(5);

/// The address of a load balancer, as `kubectl get service` shows it. A name, and not
/// `127.0.0.1`: of an address the cluster would make a rule, and have that port of the
/// engine's own loopback.
const ADDRESS: &str = "localhost";

/// A port that a service is to have here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    /// Without what became of it.
    pub port: PortHere,
    /// Where it is on the engine's loopback. `None`: it was told to have none.
    pub node: Option<u16>,
}

/// A service with what is said of it as a load balancer.
#[derive(Clone)]
struct Balanced {
    service: Service,
    /// It is a load balancer, and none that somebody else looks after.
    is_ours: bool,
    /// The addresses that it has outside of the cluster.
    outside: Vec<String>,
}

impl Named for Balanced {
    fn name(&self) -> (&str, &str) {
        self.service.name()
    }
}

fn balanced(object: &Value, state: Option<&str>) -> Option<(String, Balanced)> {
    let (id, service) = service(object, state)?;
    let is_ours = service.kind == "LoadBalancer" && object["spec"]["loadBalancerClass"].is_null();
    let outside = each(&object["status"]["loadBalancer"]["ingress"]);
    let outside = outside.map(|one| text(&one["hostname"]).or_else(|| text(&one["ip"])));
    let balanced = Balanced {
        service,
        is_ours,
        outside: outside.map(Option::unwrap_or_default).collect(),
    };
    Some((id, balanced))
}

/// Keeps what is wanted as the cluster has it, for as long as the daemon runs.
pub async fn keep<B: Backend>(engine: Arc<Engine<B>>, cluster: Arc<Cluster>) {
    let (mut state, mut kubernetes) = (engine.state(), engine.kubernetes());
    loop {
        state.borrow_and_update();
        kubernetes.borrow_and_update();
        if !is_there(&engine) {
            let wanted = engine.kubernetes().borrow().wanted;
            engine.note_services(|services| {
                services.now = false;
                // They come back with the cluster, unless it was turned off.
                if !wanted {
                    *services = Services::default();
                }
            });
            cluster.ways.send_if_modified(|ways| {
                let had = !ways.is_empty();
                ways.clear();
                had
            });
            tokio::select! {
                _ = state.changed() => {}
                _ = kubernetes.changed() => {}
            }
            continue;
        }
        // What is open leads there again once it goes on, which a connection sees to.
        if !is_on(&engine) {
            let _ = state.changed().await;
            continue;
        }
        if kubernetes.borrow().cluster.paused {
            goes(&engine).await;
            continue;
        }
        let off = async {
            while is_there(&engine) {
                tokio::select! {
                    _ = state.changed() => {}
                    _ = kubernetes.changed() => {}
                }
            }
        };
        let ended = tokio::select! {
            ended = follow(&engine, &cluster.ways) => ended,
            () = off => continue,
        };
        // What is open stays so: it leads to the same place.
        if let Err(error) = ended {
            tokio::time::sleep(AGAIN).await;
            // It ends a moment before the cluster counts as off, and that is no error.
            if is_there(&engine) {
                log!("the services of Kubernetes: {error}");
            }
        }
    }
}

/// Whether the cluster is on, though the engine may be frozen with it.
fn is_there<B: Backend>(engine: &Engine<B>) -> bool {
    engine.state().borrow().is_up() && engine.kubernetes().borrow().cluster.state == State::On
}

/// Good when the API would rather be asked anew.
async fn follow<B: Backend>(
    engine: &Arc<Engine<B>>,
    ways: &watch::Sender<Vec<Wanted>>,
) -> io::Result<()> {
    let mut kubernetes = engine.kubernetes();
    let way = Way::to(engine).await?;
    let mut services = List::ask(engine, &way, "/api/v1/services", balanced).await?;
    loop {
        let all = services.all();
        let named: Vec<_> = all.iter().map(|one| one.service.clone()).collect();
        engine.note_services(|services| {
            *services = Services {
                sites: domains::services_of(&named).collect(),
                known: true,
                now: true,
            };
        });
        let wanted = wanted(all.iter().map(|one| &one.service).collect());
        ways.send_if_modified(|ways| {
            let changed = *ways != wanted;
            *ways = wanted;
            changed
        });
        let here = kubernetes.borrow_and_update().ports.clone();
        for one in all.iter().filter(|one| one.is_ours) {
            let Some(address) = new_address(one, &here) else {
                continue;
            };
            if let Err(error) = give(engine, &way, &one.service, address).await {
                let Service {
                    namespace, name, ..
                } = &one.service;
                log!("the address of the service {namespace}/{name}: {error}");
            }
        }
        tokio::select! {
            more = services.changed() => if !more? {
                return Ok(());
            },
            _ = kubernetes.changed() => {}
        }
    }
}

/// The ports that services have here, those of the oldest first: it keeps a port that another
/// one wants, too.
fn wanted(mut services: Vec<&Service>) -> Vec<Wanted> {
    services.sort_by_key(|service| (service.created, &service.id));
    let mut all = Vec::new();
    for service in services {
        let mut had = BTreeSet::new();
        for port in &service.ports {
            let protocol = match port.protocol.as_str() {
                "TCP" => Protocol::Tcp,
                "UDP" => Protocol::Udp,
                _ => continue,
            };
            let here = match service.kind.as_str() {
                "LoadBalancer" => Some(port.port),
                "NodePort" => port.node_port,
                _ => None,
            };
            let Some(here) = here.filter(|here| had.insert((*here, protocol))) else {
                continue;
            };
            all.push(Wanted {
                port: PortHere {
                    service: service.id.clone(),
                    namespace: service.namespace.clone(),
                    name: service.name.clone(),
                    port: port.port,
                    here,
                    protocol,
                    lost: None,
                },
                node: port.node_port,
            });
        }
    }
    all
}

/// Whether a load balancer is to say that it has our address from now on, or no longer.
/// `None`: it says what it should, or what somebody else has said, or nobody knows yet.
fn new_address(one: &Balanced, here: &[PortHere]) -> Option<bool> {
    let mut ports = here.iter().filter(|port| port.service == one.service.id);
    let first = ports.next()?;
    let is_open = first.lost.is_none() && ports.all(|port| port.lost.is_none());
    let has = match &one.outside[..] {
        [] => false,
        [address] if address == ADDRESS => true,
        _ => return None,
    };
    (is_open != has).then_some(is_open)
}

/// Says in the cluster that a load balancer has our address, or takes that back.
async fn give<B: Backend>(
    engine: &Engine<B>,
    way: &Way,
    service: &Service,
    address: bool,
) -> io::Result<()> {
    let path = path_to(&service.namespace, "services", &service.name)?;
    let path = format!("{path}/status");
    let ingress = address.then(|| json!([{ "hostname": ADDRESS }]));
    let change = json!({
        // Only of this one, and not of another that has its name by now.
        "metadata": { "uid": service.id },
        "status": { "loadBalancer": { "ingress": ingress } },
    });
    let mut api = Api::connect(engine, way, false).await?;
    let answer = api.ask(Method::PATCH, &path, change.to_string()).await?;
    match answer.status() {
        StatusCode::NOT_FOUND | StatusCode::CONFLICT => Ok(()),
        status if status.is_success() => Ok(()),
        _ => Err(refusal(answer).await),
    }
}

#[cfg(test)]
mod tests {
    use hidecore_core::kubernetes::ServicePort;
    use hidecore_core::model::Lost;

    use super::*;

    fn service(id: &str, kind: &str, created: i64, ports: &[(u16, &str, Option<u16>)]) -> Service {
        let ports = ports.iter().map(|(port, protocol, node)| ServicePort {
            name: None,
            port: *port,
            protocol: (*protocol).into(),
            node_port: *node,
        });
        Service {
            id: id.into(),
            namespace: "default".into(),
            name: id.into(),
            kind: kind.into(),
            system: false,
            address: None,
            ports: ports.collect(),
            pages: None,
            created,
        }
    }

    #[test]
    fn which_ports_services_have_here() {
        let all = [
            service("young", "LoadBalancer", 9, &[(80, "TCP", Some(30001))]),
            service(
                "old",
                "LoadBalancer",
                1,
                &[
                    (80, "TCP", None),
                    (53, "UDP", Some(30002)),
                    (9, "SCTP", Some(3)),
                ],
            ),
            service(
                "node",
                "NodePort",
                2,
                &[(443, "TCP", Some(30443)), (1, "TCP", None)],
            ),
            service("inside", "ClusterIP", 0, &[(80, "TCP", None)]),
        ];
        let wanted = wanted(all.iter().collect());
        let found: Vec<_> = wanted
            .iter()
            .map(|one| (&*one.port.service, one.port.port, one.port.here, one.node))
            .collect();
        assert_eq!(
            found,
            [
                ("old", 80, 80, None),
                ("old", 53, 53, Some(30002)),
                ("node", 443, 30443, Some(30443)),
                ("young", 80, 80, Some(30001)),
            ]
        );
    }

    #[test]
    fn a_load_balancer_has_an_address_once_all_its_ports_are_open() {
        let ports = [(80, "TCP", Some(30001)), (81, "TCP", Some(30002))];
        let one = |outside: &[&str]| Balanced {
            service: service("web", "LoadBalancer", 0, &ports),
            is_ours: true,
            outside: outside.iter().map(|one| (*one).to_owned()).collect(),
        };
        let mut here: Vec<_> = wanted(vec![&one(&[]).service])
            .into_iter()
            .map(|wanted| wanted.port)
            .collect();
        assert_eq!(new_address(&one(&[]), &[]), None, "nobody knows yet");
        assert_eq!(new_address(&one(&[]), &here), Some(true));
        assert_eq!(new_address(&one(&["localhost"]), &here), None);
        assert_eq!(new_address(&one(&["10.0.0.9"]), &here), None, "another's");
        here[1].lost = Some(Lost::Taken);
        assert_eq!(new_address(&one(&[]), &here), None);
        assert_eq!(new_address(&one(&["localhost"]), &here), Some(false));
        assert_eq!(new_address(&one(&["localhost", "x"]), &here), None);
    }

    #[test]
    fn whose_load_balancer_it_is() {
        let of = |more: Value| {
            let mut object = json!({
                "metadata": { "uid": "1", "name": "web", "namespace": "default" },
                "spec": { "type": "LoadBalancer", "ports": [{ "port": 80, "nodePort": 30001 }] },
                "status": { "loadBalancer": { "ingress": [{ "ip": "10.0.0.9" }, {}] } },
            });
            for (name, value) in more.as_object().unwrap() {
                object["spec"][name] = value.clone();
            }
            balanced(&object, None).unwrap().1
        };
        assert!(of(json!({})).is_ours);
        assert_eq!(of(json!({})).outside, ["10.0.0.9", ""]);
        assert!(!of(json!({ "loadBalancerClass": "a/b" })).is_ours);
        assert!(!of(json!({ "type": "NodePort" })).is_ours);
    }
}
