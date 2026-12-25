//! What the two pages offer, and where the containers of pods are shown.

use std::sync::Arc;

use gpui::{TestAppContext, WindowAppearance};
use hidecore_client::activity::{self, Load};
use hidecore_client::model::{Container, ContainerState};
use hidecore_core::guest::Protocol;
use hidecore_core::kubernetes::{
    CONTAINER_LABEL, Cluster, Contents, Kubernetes, Level, NAME_LABEL, NO_CONTAINER, Owner,
    POD_LABEL, PortHere, Service, ServicePort, State,
};
use hidecore_core::model::{EngineState, Lost};

use super::*;
use crate::containers::Containers;
use crate::pane::HasFacts;
use crate::services::Services;

fn pod(name: &str, containers: &[&str]) -> Pod {
    Pod {
        id: format!("{name}-uid"),
        namespace: "default".into(),
        name: name.into(),
        state: "Running".into(),
        level: Level::Running,
        why: None,
        system: false,
        restarts: 0,
        created: 0,
        owner: Some(Owner {
            kind: "ReplicaSet".into(),
            name: "web-5d".into(),
        }),
        containers: containers
            .iter()
            .map(|one| PodContainer {
                name: (*one).into(),
                image: "nginx".into(),
                id: Some(format!("{one}-id")),
                running: true,
                ready: true,
            })
            .collect(),
    }
}

/// `of`: the pod, and the container's name in it.
fn container(name: &str, of: Option<(&str, &str)>) -> Container {
    let labels = of.map(|(pod, inside)| {
        [
            (POD_LABEL, format!("{pod}-uid")),
            (NAME_LABEL, pod.to_owned()),
            (CONTAINER_LABEL, inside.to_owned()),
        ]
        .map(|(label, value)| (label.to_owned(), value))
    });
    Container {
        id: format!("{name}-id"),
        name: name.into(),
        image: "nginx".into(),
        image_id: "nginx-id".into(),
        state: ContainerState::Running,
        health: None,
        exit_code: None,
        created: 0,
        ports: Vec::new(),
        volumes: Vec::new(),
        networks: Vec::new(),
        labels: labels.into_iter().flatten().collect(),
    }
}

fn snapshot(contents: Contents) -> Snapshot {
    let containers = vec![
        container("db", None),
        container("k8s_web", Some(("web-1", "web"))),
        container("k8s_POD", Some(("web-1", NO_CONTAINER))),
    ];
    Snapshot {
        engine: Some(EngineState::Running),
        loaded: true,
        containers: Arc::new(containers),
        kubernetes: Kubernetes {
            wanted: true,
            cluster: Cluster {
                state: State::On,
                pods: 1,
                ..Cluster::default()
            },
            ..Kubernetes::default()
        },
        cluster: Arc::new(contents),
        ..Snapshot::default()
    }
}

fn labels(extras: Vec<Extra>) -> Vec<String> {
    let labels = extras.into_iter().filter_map(|extra| match extra {
        Extra::Item(offer) => Some(offer.label.to_string()),
        Extra::Rule => None,
    });
    labels.collect()
}

#[test]
fn a_pod_s_containers_are_not_among_the_user_s() {
    let mut now = snapshot(Contents::default());
    let names = |now: &Snapshot| {
        let shown = Containers::find(now, "", Containers::COLUMNS[0].0, false);
        shown.into_iter().map(|one| one.name).collect::<Vec<_>>()
    };
    assert_eq!(names(&now), ["db"]);
    // Nothing of what they use is lost.
    let load = |cpus| Load {
        cpus,
        ..Load::default()
    };
    let loads = [("k8s_web-id", load(0.5)), ("k8s_POD-id", load(0.25))];
    let loads = loads.map(|(id, load)| (id.to_owned(), load)).into();
    let [pod] = &activity::pods(&now, &loads)[..] else {
        panic!("one pod");
    };
    assert_eq!((&*pod.id, &*pod.name), ("web-1-uid", "web-1"));
    assert_eq!(pod.load, Some(load(0.75)));
    // Those of another computer have no other page.
    now.far = Some(hidecore_client::live::Far {
        name: "server".into(),
        connection: hidecore_client::remote::State::Connected,
        seen: None,
    });
    assert_eq!(names(&now), ["db", "k8s_POD", "k8s_web"]);
}

#[test]
fn what_is_kubernetes_own_is_only_looked_at() {
    let now = snapshot(Contents::default());
    let one = pod("web-1", &["web"]);
    assert_eq!(Pods::verbs(&one), [Verb::Shell, Verb::Delete]);
    assert_eq!(labels(Pods::extras(&one, &now)), ["Logs"]);
    let two = pod("web-1", &["web", "log"]);
    assert_eq!(
        labels(Pods::extras(&two, &now)),
        ["Open a Shell In", "Logs"]
    );
    let own = Pod {
        system: true,
        ..one.clone()
    };
    assert_eq!(Pods::verbs(&own), [Verb::Shell]);
    assert_eq!(Pods::refused(&own), [(Verb::Delete, KUBERNETES_OWN)]);
    let (title, text) = Pods::question(Verb::Delete, &one);
    assert_eq!(title, "Delete the pod web-1?");
    assert!(text.starts_with("A new one is made in its place by the replica set web-5d."));
}

#[gpui::test]
fn a_page_without_a_list_says_why(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_global(Colors::of(WindowAppearance::Dark)));
    let known = Contents {
        known: true,
        pods: vec![pod("web-1", &["web"])],
        ..Contents::default()
    };
    let mut says = |now: &Snapshot| {
        let store = cx.new(|cx| Store::for_a_test(now.clone(), cx));
        cx.update(|cx| (Pods::is_known(now), Pods::instead(&store, cx).is_some()))
    };
    let mut now = snapshot(known);
    assert!(says(&now).0);
    now.cluster = Arc::default();
    for state in [
        State::On,
        State::Starting,
        State::Off,
        State::Failed { why: "no".into() },
    ] {
        now.kubernetes.cluster.state = state;
        assert_eq!(says(&now), (false, true));
    }
    now.engine = Some(EngineState::Stopped);
    assert_eq!(says(&now), (false, true));
}

#[test]
fn a_service_says_how_to_reach_it() {
    let service = Service {
        id: "web-uid".into(),
        namespace: "default".into(),
        name: "web".into(),
        kind: "ClusterIP".into(),
        system: false,
        address: Some("10.43.0.9".into()),
        ports: vec![ServicePort {
            name: None,
            port: 80,
            protocol: "TCP".into(),
            node_port: None,
        }],
        pages: None,
        created: 0,
    };
    let mut now = snapshot(Contents {
        known: true,
        services: vec![service.clone()],
        ..Contents::default()
    });
    assert_eq!(
        labels(Services::extras(&service, &now)),
        [
            "Copy the Command for Port 8080",
            "Copy Its Name in the Cluster"
        ]
    );
    assert!(Services::here(&service, &now).is_none());

    // By its name it needs none in its details.
    now.domains = Some(80);
    let address = Services::address(&service, &now);
    let page = "http://web.default.k8s.hidecore.localhost";
    assert_eq!(address.as_deref(), Some(page));
    assert!(Services::to_copy(&service, &now).is_none());
    assert_eq!(
        labels(Services::extras(&service, &now)),
        [
            "Open in the Browser",
            "Copy Its Address",
            "Copy the Command for Port 8080",
            "Copy Its Name in the Cluster"
        ]
    );
    now.domains = None;

    // One that has its port here needs no command.
    now.kubernetes.ports = vec![PortHere {
        service: "web-uid".into(),
        namespace: "default".into(),
        name: "web".into(),
        port: 80,
        here: 80,
        protocol: Protocol::Tcp,
        lost: None,
    }];
    assert_eq!(
        labels(Services::extras(&service, &now)),
        ["Open in the Browser", "Copy Its Name in the Cluster"]
    );
    let here = Services::here(&service, &now).unwrap();
    let page = "http://localhost:80".to_owned();
    assert_eq!(here.at, [("localhost:80".to_owned(), Some(page))]);
    assert!(here.not.is_empty() && Services::to_copy(&service, &now).is_none());
    now.kubernetes.ports[0].lost = Some(Lost::Taken);
    let here = Services::here(&service, &now).unwrap();
    assert!(here.at.is_empty() && here.not[0].starts_with("Port 80 is taken"));
    assert!(Services::to_copy(&service, &now).is_some());
}
