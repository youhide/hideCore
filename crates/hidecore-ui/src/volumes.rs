//! The Volumes section.

use gpui::{Context, Div};
use hidecore_client::files::Place;
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::show::{self, Size, VolumeColumn as Column, VolumeRow};
use hidecore_client::unused::What;

use crate::extra::{Does, Extra, Offer};
use crate::icons::Icon;
use crate::list::{Cell, Kind, ListEvent, Verb, names};
use crate::new_volume::{NewVolume, Purpose};
use crate::pane::{FILES, Facts, FactsPane, HasFacts, moment};
use crate::store::{Deed, Store};
use crate::table::Width;
use crate::unused::Leftovers;
use crate::volume_snapshots::{self, DeleteVolume, Purpose as Copy, users_of};

pub struct Volumes;

/// What it takes with its snapshots.
fn size(row: &VolumeRow, snapshot: &Snapshot) -> String {
    let size = row.size(snapshot).map(|size| Size(size).to_string());
    size.unwrap_or_default()
}

/// `640 MB, and 1.3 GB in 2 snapshots`.
fn sizes(row: &VolumeRow, snapshot: &Snapshot) -> String {
    let own = snapshot.volume_sizes.get(row.name());
    let own = own.filter(|_| row.is_there);
    let own = own.map(|size| Size(*size).to_string()).unwrap_or_default();
    if row.snapshots.is_empty() {
        return own;
    }
    let kept = format!("{} in {}", Size(row.kept()), row.count());
    match own.is_empty() {
        true => kept,
        false => format!("{own}, and {kept}"),
    }
}

impl Kind for Volumes {
    type Item = VolumeRow;
    type Column = Column;
    type Pane = FactsPane<Self>;
    type Form = NewVolume;

    const NAME: &'static str = "volumes";
    const COLUMNS: &'static [(Column, &'static str, Width)] = &[
        (Column::Name, "Name", Width::Share),
        (Column::Size, "Size", Width::Fixed(90.)),
        (Column::Used, "Used by", Width::Fixed(175.)),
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

    fn find(snapshot: &Snapshot, filter: &str, column: Column, descending: bool) -> Vec<VolumeRow> {
        show::volumes(snapshot, filter, column, descending)
    }

    fn all(snapshot: &Snapshot) -> Option<usize> {
        snapshot.all.volumes
    }

    fn id(row: &VolumeRow) -> &str {
        row.name()
    }

    fn name(row: &VolumeRow) -> String {
        row.name().to_owned()
    }

    fn cell(row: &VolumeRow, column: Column, snapshot: &Snapshot, _: i64) -> Cell {
        let is_less = !row.is_there || row.used.item.is_anonymous();
        match column {
            Column::Name if is_less => Cell::Muted(row.name().to_owned()),
            Column::Name => Cell::Text(row.name().to_owned()),
            Column::Size => Cell::Muted(size(row, snapshot)),
            Column::Used if row.is_there => Cell::Muted(row.used.count()),
            Column::Used => Cell::Muted(format!("Deleted, {}", row.count())),
            Column::Created => Cell::Muted(moment(&row.used.item.created)),
        }
    }

    fn verbs(_: &VolumeRow) -> Vec<Verb> {
        vec![Verb::Delete]
    }

    fn extras(row: &VolumeRow, snapshot: &Snapshot) -> Vec<Extra> {
        if !row.is_there {
            return Vec::new();
        }
        let volume = &row.used.item;
        let name = &volume.name;
        let containers = snapshot.containers.iter();
        let show = containers.filter(|one| one.volumes.contains(name));
        let show = show.map(|one| {
            let event = ListEvent::Container(one.id.clone());
            Offer::new(one.title().to_owned(), Does::Tell(event)).into()
        });
        let duplicate = Purpose::Duplicate(name.clone());
        let export = Purpose::Export(name.clone());
        let mut extras = vec![
            Offer::new("Files", Does::Look(FILES))
                .icon(Icon::Folder)
                .into(),
            Offer::open("Show Container", show.collect(), "no containers")
                .icon(Icon::Container)
                .into(),
            Extra::Rule,
        ];
        if volume.is_elsewhere {
            // Only a container of its own reads those files.
            extras.push(duplicate.offer("Duplicate…").icon(Icon::Volume).into());
        } else {
            let take = Copy::Take.offer("Take a Snapshot…", name);
            let second = Copy::Second(None).offer("Duplicate…", name);
            extras.push(take.into());
            extras.push(second.icon(Icon::Volume).into());
        }
        extras.extend([
            export
                .offer("Export to a File…")
                .icon(Icon::ArrowDown)
                .into(),
            Purpose::Import
                .offer("New Volume from a File…")
                .icon(Icon::ArrowUp)
                .into(),
        ]);
        extras
    }

    fn action(_: Verb, row: &VolumeRow) -> Deed {
        let name = row.name().to_owned();
        if row.is_there {
            return Action::RemoveVolume(name).into();
        }
        let snapshots = row.snapshots.iter();
        let snapshots = snapshots.map(|one| one.snapshot.name.clone()).collect();
        Action::ForgetVolumeSnapshots(name, snapshots).into()
    }

    fn question(_: Verb, row: &VolumeRow) -> (String, String) {
        if !row.is_there {
            return (
                format!("Delete {} of {}?", row.count(), row.name()),
                "The volume is deleted already. Nothing is left of it then.".to_owned(),
            );
        }
        (
            format!("Delete the volume {}?", row.name()),
            format!(
                "{}Everything in it is lost, and cannot be brought back.",
                users_of(row)
            ),
        )
    }

    fn asks_in(_: Verb, row: &VolumeRow) -> Option<Offer> {
        let row = (row.is_there && !row.snapshots.is_empty()).then(|| row.clone())?;
        Some(Offer::edit("Delete…", move |store, window, cx| {
            DeleteVolume::new(store, row.clone(), window, cx)
        }))
    }

    fn lost(_: Verb, rows: &[VolumeRow]) -> String {
        let lost = "Everything in them is lost, and cannot be brought back.";
        let stay = rows.iter();
        let stay = stay.filter(|row| row.is_there && !row.snapshots.is_empty());
        let stay: Vec<_> = stay.map(VolumeRow::name).collect();
        let gone = rows.iter().filter(|row| !row.is_there);
        let gone: Vec<_> = gone.map(VolumeRow::name).collect();
        let mut said = vec![lost.to_owned()];
        if !stay.is_empty() {
            said.push(format!("The snapshots of {} stay.", names(&stay)));
        }
        if !gone.is_empty() {
            let of = names(&gone);
            said.push(format!("Of {of} there are only snapshots, and those go."));
        }
        said.join(" ")
    }

    fn opened(store: &Store) {
        if let Some(live) = store.live() {
            live.read_volume_sizes();
        }
    }
}

impl HasFacts for Volumes {
    fn place(row: &VolumeRow) -> Option<Place> {
        let name = row.name().to_owned();
        row.is_there.then_some(Place::Volume { name })
    }

    fn about(row: &VolumeRow, snapshot: &Snapshot) -> String {
        let sizes = sizes(row, snapshot);
        if !row.is_there {
            return format!("Deleted  {sizes}");
        }
        if row.used.item.is_anonymous() {
            return format!("Named by Docker  {sizes}");
        }
        sizes
    }

    fn facts(row: &VolumeRow, _: &Snapshot) -> Facts {
        let volume = &row.used.item;
        let project = volume.project().unwrap_or_default();
        vec![
            (
                "Used by",
                row.used
                    .by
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

    fn more(row: &VolumeRow, cx: &mut Context<FactsPane<Self>>) -> Option<Div> {
        volume_snapshots::section(row, cx)
    }
}
