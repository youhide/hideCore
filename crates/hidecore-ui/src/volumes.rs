//! The Volumes section.

use hidecore_client::files::Place;
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::model::Volume;
use hidecore_client::show::{self, Size, Used, VolumeColumn as Column};
use hidecore_client::unused::What;

use crate::form::NoForm;
use crate::list::{Cell, Kind, Verb};
use crate::pane::{Facts, FactsPane, HasFacts, moment};
use crate::store::{Deed, Store};
use crate::table::Width;
use crate::unused::Leftovers;

pub struct Volumes;

fn size(volume: &Volume, snapshot: &Snapshot) -> String {
    snapshot
        .volume_sizes
        .get(&volume.name)
        .map(|size| Size(*size).to_string())
        .unwrap_or_default()
}

impl Kind for Volumes {
    type Item = Used<Volume>;
    type Column = Column;
    type Pane = FactsPane<Self>;
    type Form = NoForm;

    const NAME: &'static str = "volumes";
    const COLUMNS: &'static [(Column, &'static str, Width)] = &[
        (Column::Name, "Name", Width::Share),
        (Column::Size, "Size", Width::Fixed(90.)),
        (Column::Used, "Used by", Width::Fixed(130.)),
        (Column::Created, "Created", Width::Fixed(130.)),
    ];
    const UNUSED: Option<&'static Leftovers> = Some(&Leftovers {
        what: What::Volumes,
        about: "No container has these, running or not. A project that was taken down may still have its data here, so those with a name are only deleted if you choose them.",
    });
    const VERBS: usize = 1;
    const HINT: &'static str = "Try: docker volume create data";

    fn find(
        snapshot: &Snapshot,
        filter: &str,
        column: Column,
        descending: bool,
    ) -> Vec<Used<Volume>> {
        show::volumes(snapshot, filter, column, descending)
    }

    fn id(used: &Used<Volume>) -> &str {
        &used.item.name
    }

    fn name(used: &Used<Volume>) -> String {
        used.item.name.clone()
    }

    fn cell(used: &Used<Volume>, column: Column, snapshot: &Snapshot, _: i64) -> Cell {
        match column {
            Column::Name if used.item.is_anonymous() => Cell::Muted(used.item.name.clone()),
            Column::Name => Cell::Text(used.item.name.clone()),
            Column::Size => Cell::Muted(size(&used.item, snapshot)),
            Column::Used => Cell::Muted(used.count()),
            Column::Created => Cell::Muted(moment(&used.item.created)),
        }
    }

    fn verbs(_: &Used<Volume>) -> Vec<Verb> {
        vec![Verb::Delete]
    }

    fn action(_: Verb, used: &Used<Volume>) -> Deed {
        Action::RemoveVolume(used.item.name.clone()).into()
    }

    fn question(_: Verb, used: &Used<Volume>) -> (String, String) {
        let users = match used.by.len() {
            0 => String::new(),
            _ => format!(
                "Docker keeps it while it is used by {}. ",
                used.by.join(", ")
            ),
        };
        (
            format!("Delete the volume {}?", used.item.name),
            format!("{users}Everything in it is lost, and cannot be brought back."),
        )
    }

    fn lost(_: Verb, _: &[Used<Volume>]) -> String {
        "Everything in them is lost, and cannot be brought back.".to_owned()
    }

    fn opened(store: &Store) {
        if let Some(live) = store.live() {
            live.read_volume_sizes();
        }
    }
}

impl HasFacts for Volumes {
    fn place(used: &Used<Volume>) -> Option<Place> {
        let name = used.item.name.clone();
        Some(Place::Volume { name })
    }

    fn about(used: &Used<Volume>, snapshot: &Snapshot) -> String {
        if used.item.is_anonymous() {
            return format!("Named by Docker  {}", size(&used.item, snapshot));
        }
        size(&used.item, snapshot)
    }

    fn facts(used: &Used<Volume>, _: &Snapshot) -> Facts {
        let volume = &used.item;
        let project = volume.project().unwrap_or_default();
        vec![
            (
                "Used by",
                used.by
                    .iter()
                    .map(|name| (String::new(), name.clone()))
                    .collect(),
            ),
            (
                "Volume",
                vec![
                    ("Project".into(), project.to_owned()),
                    ("Driver".into(), volume.driver.clone()),
                    ("Created".into(), moment(&volume.created)),
                ],
            ),
            ("Labels", volume.labels.clone().into_iter().collect()),
        ]
    }
}
