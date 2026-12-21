//! The Networks section.

use hidecore_client::live::{Action, Snapshot};
use hidecore_client::model::Network;
use hidecore_client::show::{self, NetworkColumn as Column, Used};

use crate::list::{Cell, Kind, Verb};
use crate::pane::{Facts, FactsPane, HasFacts};
use crate::table::Width;

pub struct Networks;

impl Kind for Networks {
    type Item = Used<Network>;
    type Column = Column;
    type Pane = FactsPane<Self>;

    const NAME: &'static str = "networks";
    const COLUMNS: &'static [(Column, &'static str, Width)] = &[
        (Column::Name, "Name", Width::Share),
        (Column::Driver, "Driver", Width::Fixed(90.)),
        (Column::Subnet, "Subnet", Width::Fixed(160.)),
        (Column::Used, "Used by", Width::Fixed(130.)),
    ];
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

    fn action(_: Verb, used: &Used<Network>) -> Action {
        Action::RemoveNetwork(used.item.id.clone())
    }

    fn question(used: &Used<Network>) -> (String, String) {
        let users = match used.by.len() {
            0 => String::new(),
            _ => format!("It is used by {}. ", used.by.join(", ")),
        };
        (
            format!("Delete the network {}?", used.item.name),
            format!("{users}Docker keeps it while a running container is in it."),
        )
    }
}

impl HasFacts for Networks {
    fn about(used: &Used<Network>, _: &Snapshot) -> String {
        if used.item.is_builtin() {
            return "Docker's own".to_owned();
        }
        used.count()
    }

    fn facts(used: &Used<Network>, _: &Snapshot) -> Facts {
        let network = &used.item;
        let project = network.project().unwrap_or_default();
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
                    ("ID".into(), network.id.chars().take(12).collect()),
                ],
            ),
            ("Labels", network.labels.clone().into_iter().collect()),
        ]
    }
}
