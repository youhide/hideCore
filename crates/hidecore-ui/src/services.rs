//! The Services section, which is there while Kubernetes is on (ADR 0038).

use gpui::{AnyElement, App, Entity};
use hidecore_client::live::Snapshot;
use hidecore_client::pods::{self, ServiceColumn as Column};
use hidecore_client::show;
use hidecore_core::kubernetes::Service;

use crate::containers::open_pages;
use crate::engine;
use crate::extra::{Extra, Offer};
use crate::form::NoForm;
use crate::list::{Cell, Kind, Verb};
use crate::pane::{Facts, FactsPane, HasFacts, Here, ToCopy, now};
use crate::pods::KUBERNETES_OWN;
use crate::store::{Deed, Store};
use crate::table::Width;

pub struct Services;

/// The name that pods reach it by, from any namespace.
fn name_inside(service: &Service) -> String {
    format!("{}.{}.svc.cluster.local", service.name, service.namespace)
}

impl Kind for Services {
    type Item = Service;
    type Column = Column;
    type Pane = FactsPane<Self>;
    type Form = NoForm;

    const NAME: &'static str = "services";
    const COLUMNS: &'static [(Column, &'static str, Width)] = &[
        (Column::Name, "Name", Width::Share),
        (Column::Ports, "Ports", Width::Share),
        (Column::Kind, "Type", Width::Fixed(120.)),
        (Column::Namespace, "Namespace", Width::Fixed(130.)),
        (Column::Created, "Created", Width::Fixed(120.)),
    ];
    /// They are the user's files: what is deleted here would come back with the next `apply`.
    const VERBS: usize = 0;
    const HINT: &'static str =
        "Try: kubectl expose deployment web --type LoadBalancer --port 8080 --target-port 80";

    fn find(snapshot: &Snapshot, filter: &str, column: Column, descending: bool) -> Vec<Service> {
        pods::services(snapshot, filter, column, descending)
    }

    fn is_known(snapshot: &Snapshot) -> bool {
        snapshot.cluster.known
    }

    fn instead(store: &Entity<Store>, cx: &App) -> Option<AnyElement> {
        engine::instead_of_cluster(store, cx)
    }

    fn id(service: &Service) -> &str {
        &service.id
    }

    fn name(service: &Service) -> String {
        service.name.clone()
    }

    fn cell(service: &Service, column: Column, snapshot: &Snapshot, now: i64) -> Cell {
        match column {
            Column::Name if service.system => Cell::Muted(service.name.clone()),
            Column::Name => Cell::Text(service.name.clone()),
            Column::Ports => Cell::Muted(pods::some_ports(service, snapshot)),
            Column::Kind => Cell::Muted(service.kind.clone()),
            Column::Namespace => Cell::Muted(service.namespace.clone()),
            Column::Created => Cell::Muted(show::ago(service.created, now)),
        }
    }

    fn verbs(_: &Service) -> Vec<Verb> {
        Vec::new()
    }

    fn extras(service: &Service, snapshot: &Snapshot) -> Vec<Extra> {
        let pages = pods::pages(service, snapshot);
        let pages = (!pages.is_empty()).then(|| open_pages(pages).into());
        let address = pods::address(service, snapshot);
        let address = address.map(|url| Offer::copy("Copy Its Address", url).into());
        let ways = pods::ways(service, snapshot).into_iter();
        let ways = ways.map(|way| {
            Offer::copy(
                format!("Copy the Command for Port {}", way.here),
                way.command,
            )
            .into()
        });
        let inside = Offer::copy("Copy Its Name in the Cluster", name_inside(service)).into();
        let first = pages.into_iter().chain(address);
        first.chain(ways).chain([inside]).collect()
    }

    fn action(_: Verb, _: &Service) -> Deed {
        unreachable!("it has no verbs")
    }

    fn question(_: Verb, _: &Service) -> (String, String) {
        unreachable!("it has no verbs")
    }

    fn lost(_: Verb, _: &[Service]) -> String {
        unreachable!("it has no verbs")
    }
}

impl HasFacts for Services {
    fn about(service: &Service, _: &Snapshot) -> String {
        service.namespace.clone()
    }

    fn facts(service: &Service, _: &Snapshot) -> Facts {
        let ports = service.ports.iter().map(|port| {
            let name = port.name.clone().unwrap_or_default();
            (name, pods::port(port))
        });
        let own = if service.system { KUBERNETES_OWN } else { "" };
        vec![
            ("Ports", ports.collect()),
            (
                "Service",
                vec![
                    ("Type".into(), service.kind.clone()),
                    ("Name inside".into(), name_inside(service)),
                    (
                        "Address inside".into(),
                        service.address.clone().unwrap_or_default(),
                    ),
                    ("Namespace".into(), service.namespace.clone()),
                    ("Created".into(), show::ago(service.created, now())),
                    ("Whose".into(), own.into()),
                ],
            ),
        ]
    }

    fn address(service: &Service, snapshot: &Snapshot) -> Option<String> {
        pods::address(service, snapshot)
    }

    fn here(service: &Service, snapshot: &Snapshot) -> Option<Here> {
        let mut here = Here {
            at: Vec::new(),
            not: Vec::new(),
        };
        for port in pods::ports_here(service, snapshot) {
            match pods::answers(port) {
                Ok(at) => here.at.push((at, pods::page(port))),
                Err(why) => here.not.push(why),
            }
        }
        let is_there = !here.at.is_empty() || !here.not.is_empty();
        is_there.then_some(here)
    }

    fn to_copy(service: &Service, snapshot: &Snapshot) -> Option<ToCopy> {
        // Its name needs none.
        let mut ways = pods::ways(service, snapshot);
        ways.retain(|way| !way.is_named);
        let first = ways.first()?.here;
        Some(ToCopy {
            title: "Reach it from this computer",
            about: format!(
                "Run this in a terminal: it answers on localhost:{first} for as long as the \
                 command runs.",
            ),
            texts: ways.into_iter().map(|way| way.command).collect(),
        })
    }
}
