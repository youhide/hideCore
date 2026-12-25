//! The Networks section.

use hidecore_client::live::{Action, Snapshot};
use hidecore_client::model::{Container, Network};
use hidecore_client::networks;
use hidecore_client::show::{self, NetworkColumn as Column, Used};
use hidecore_client::unused::What;

use crate::extra::{Does, Extra, Offer};
use crate::icons::Icon;
use crate::list::{Cell, Kind, ListEvent, Verb};
use crate::new_network::NewNetwork;
use crate::pane::{Facts, FactsPane, HasFacts};
use crate::store::Deed;
use crate::table::Width;
use crate::unused::Leftovers;

pub struct Networks;

const DOCKERS_OWN: &str = "Docker's own";

/// Whether a container is in it from its beginning or never.
fn is_closed(name: &str) -> bool {
    matches!(name, "host" | "none")
}

impl Kind for Networks {
    type Item = Used<Network>;
    type Column = Column;
    type Pane = FactsPane<Self>;
    type Form = NewNetwork;

    const NAME: &'static str = "networks";
    const COLUMNS: &'static [(Column, &'static str, Width)] = &[
        (Column::Name, "Name", Width::Share),
        (Column::Driver, "Driver", Width::Fixed(90.)),
        (Column::Subnet, "Subnet", Width::Fixed(160.)),
        (Column::Used, "Used by", Width::Fixed(130.)),
    ];
    const MAKES: &'static str = "New Network";
    const ELSEWHERE: bool = true;
    const UNUSED: Option<&'static Leftovers> = Some(&Leftovers {
        what: What::Networks,
        about: "No container is in these, running or not.",
    });
    const VERBS: usize = 1;
    const HINT: &'static str = "Try: docker network create shared";

    fn find(
        snapshot: &Snapshot,
        filter: &str,
        column: Column,
        descending: bool,
    ) -> Vec<Used<Network>> {
        show::networks(snapshot, filter, column, descending)
    }

    fn all(snapshot: &Snapshot) -> Option<usize> {
        snapshot.all.networks
    }

    fn id(used: &Used<Network>) -> &str {
        &used.item.id
    }

    fn name(used: &Used<Network>) -> String {
        used.item.name.clone()
    }

    fn cell(used: &Used<Network>, column: Column, _: &Snapshot, _: i64) -> Cell {
        match column {
            Column::Name => Cell::Text(used.item.name.clone()),
            Column::Driver => Cell::Muted(used.item.driver.clone()),
            Column::Subnet => Cell::Muted(used.item.subnets.join(", ")),
            Column::Used => Cell::Muted(used.count()),
        }
    }

    fn verbs(used: &Used<Network>) -> Vec<Verb> {
        if used.item.is_builtin() {
            Vec::new()
        } else {
            vec![Verb::Delete]
        }
    }

    fn refused(used: &Used<Network>) -> Vec<(Verb, &'static str)> {
        if used.item.is_builtin() {
            vec![(Verb::Delete, DOCKERS_OWN)]
        } else {
            Vec::new()
        }
    }

    fn extras(used: &Used<Network>, snapshot: &Snapshot) -> Vec<Extra> {
        let network = &used.item;
        let is_in = |one: &&Container| one.networks.contains(&network.name);
        // Those of the host, and those without any, can be in no other.
        let is_alone = |one: &Container| one.networks.iter().any(|name| is_closed(name));
        let of = |containers: Vec<&Container>, offer: &dyn Fn(&Container) -> Offer| {
            let offers = containers.into_iter().map(|one| Extra::Item(offer(one)));
            offers.collect::<Vec<_>>()
        };
        // Kubernetes sees to the networks of pods.
        let all = snapshot.own();
        let (inside, outside): (Vec<_>, Vec<_>) = all.partition(is_in);
        let others = outside.into_iter().filter(|one| !is_alone(one)).collect();
        let connect = of(others, &|one| {
            let (id, container) = (network.id.clone(), one.id.clone());
            let what = format!("connect {} to {}", one.name, network.name);
            Offer::docker(one.name.clone(), "Connecting", what, move |engine| {
                networks::connect(engine, &id, &container)
            })
        });
        let disconnect = of(inside.clone(), &|one| {
            let (id, container) = (network.id.clone(), one.id.clone());
            let what = format!("disconnect {} from {}", one.name, network.name);
            Offer::docker(one.name.clone(), "Disconnecting", what, move |engine| {
                networks::disconnect(engine, &id, &container)
            })
        });
        let show = of(inside, &|one| {
            let event = ListEvent::Container(one.id.clone());
            Offer::new(one.name.clone(), Does::Tell(event))
        });
        let mut members = [
            Offer::open("Connect", connect, "no other container").icon(Icon::Plus),
            Offer::open("Disconnect", disconnect, "no containers").icon(Icon::Minus),
        ];
        if is_closed(&network.name) {
            for offer in &mut members {
                offer.off = Some(DOCKERS_OWN.into());
            }
        }
        let show = Offer::open("Show Container", show, "no containers").icon(Icon::Container);
        members.into_iter().chain([show]).map(Extra::Item).collect()
    }

    fn action(_: Verb, used: &Used<Network>) -> Deed {
        Action::RemoveNetwork(used.item.id.clone()).into()
    }

    fn question(_: Verb, used: &Used<Network>) -> (String, String) {
        let users = match used.by.len() {
            0 => String::new(),
            _ => format!("It is used by {}. ", used.by.join(", ")),
        };
        (
            format!("Delete the network {}?", used.item.name),
            format!("{users}Docker keeps it while a running container is in it."),
        )
    }

    fn lost(_: Verb, _: &[Used<Network>]) -> String {
        "A container made for one of them needs it to be created again.".to_owned()
    }
}

impl HasFacts for Networks {
    fn about(used: &Used<Network>, _: &Snapshot) -> String {
        if used.item.is_builtin() {
            return DOCKERS_OWN.to_owned();
        }
        used.count()
    }

    fn facts(used: &Used<Network>, _: &Snapshot) -> Facts {
        let network = &used.item;
        let project = network.project().unwrap_or_default();
        let outside = if network.internal { "No" } else { "" };
        vec![
            (
                "Used by",
                used.by
                    .iter()
                    .map(|name| (String::new(), name.clone()))
                    .collect(),
            ),
            (
                "Network",
                vec![
                    ("Project".into(), project.to_owned()),
                    ("Driver".into(), network.driver.clone()),
                    ("Subnet".into(), network.subnets.join(", ")),
                    ("Reaches outside".into(), outside.to_owned()),
                    ("ID".into(), network.id.chars().take(12).collect()),
                ],
            ),
            ("Labels", network.labels.clone().into_iter().collect()),
        ]
    }
}
