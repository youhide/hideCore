//! The Volumes section.

use hidecore_client::files::Place;
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::model::Volume;
use hidecore_client::show::{self, Size, Used, VolumeColumn as Column};
use hidecore_client::unused::What;

use crate::extra::{Does, Extra, Offer};
use crate::icons::Icon;
use crate::list::{Cell, Kind, ListEvent, Verb};
use crate::new_volume::{NewVolume, Purpose};
use crate::pane::{FILES, Facts, FactsPane, HasFacts, moment};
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
    type Form = NewVolume;

    const NAME: &'static str = "volumes";
    const COLUMNS: &'static [(Column, &'static str, Width)] = &[
        (Column::Name, "Name", Width::Share),
        (Column::Size, "Size", Width::Fixed(90.)),
        (Column::Used, "Used by", Width::Fixed(130.)),
        (Column::Created, "Created", Width::Fixed(130.)),
    ];
    const ONLY_HERE: Option<Column> = Some(Column::Size);
    const UNUSED: Option<&'static Leftovers> = Some(&Leftovers {
        what: What::Volumes,
        about: "No container has these, running or not. A project that was taken down may still have its data here, so those with a name are only deleted if you choose them.",
    });
    const MAKES: &'static str = "New Volume";
    const ELSEWHERE: bool = true;
    const VERBS: usize = 1;
    const HINT: &'static str = "What containers keep in one stays when they are deleted.";

    fn find(
        snapshot: &Snapshot,
        filter: &str,
        column: Column,
        descending: bool,
    ) -> Vec<Used<Volume>> {
        show::volumes(snapshot, filter, column, descending)
    }

    fn all(snapshot: &Snapshot) -> Option<usize> {
        snapshot.all.volumes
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

    fn extras(used: &Used<Volume>, snapshot: &Snapshot) -> Vec<Extra> {
        let name = &used.item.name;
        let containers = snapshot.containers.iter();
        let show = containers.filter(|one| one.volumes.contains(name));
        let show = show.map(|one| {
            let event = ListEvent::Container(one.id.clone());
            Offer::new(one.title().to_owned(), Does::Tell(event)).into()
        });
        let duplicate = Purpose::Duplicate(name.clone());
        let export = Purpose::Export(name.clone());
        vec![
            Offer::new("Files", Does::Look(FILES))
                .icon(Icon::Folder)
                .into(),
            Offer::open("Show Container", show.collect(), "no containers")
                .icon(Icon::Container)
                .into(),
            Extra::Rule,
            duplicate.offer("Duplicate…").icon(Icon::Volume).into(),
            export
                .offer("Export to a File…")
                .icon(Icon::ArrowDown)
                .into(),
            Purpose::Import
                .offer("New Volume from a File…")
                .icon(Icon::ArrowUp)
                .into(),
        ]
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
