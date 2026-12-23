//! The Images section.

use hidecore_client::files::Place;
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::model::Image;
use hidecore_client::show::{self, ImageColumn as Column, Size, Used};
use hidecore_client::unused::What;

use crate::form::NoForm;
use crate::list::{Cell, Kind, Verb};
use crate::pane::{Facts, FactsPane, HasFacts, now};
use crate::store::Deed;
use crate::table::Width;
use crate::unused::Leftovers;

pub struct Images;

impl Kind for Images {
    type Item = Used<Image>;
    type Column = Column;
    type Pane = FactsPane<Self>;
    type Form = NoForm;

    const NAME: &'static str = "images";
    const COLUMNS: &'static [(Column, &'static str, Width)] = &[
        (Column::Name, "Name", Width::Share),
        (Column::Size, "Size", Width::Fixed(90.)),
        (Column::Used, "Used by", Width::Fixed(130.)),
        (Column::Created, "Created", Width::Fixed(130.)),
    ];
    const UNUSED: Option<&'static Leftovers> = Some(&Leftovers {
        what: What::Images,
        about: "No container is made of these, running or not.",
    });
    const VERBS: usize = 1;
    const HINT: &'static str = "Try: docker pull alpine";

    fn find(
        snapshot: &Snapshot,
        filter: &str,
        column: Column,
        descending: bool,
    ) -> Vec<Used<Image>> {
        show::images(snapshot, filter, column, descending)
    }

    fn id(used: &Used<Image>) -> &str {
        &used.item.id
    }

    fn name(used: &Used<Image>) -> String {
        show::image(show::image_name(&used.item)).to_owned()
    }

    fn cell(used: &Used<Image>, column: Column, _: &Snapshot, now: i64) -> Cell {
        match column {
            Column::Name => {
                let more = match used.item.tags.len() {
                    0 | 1 => String::new(),
                    tags => format!("  +{}", tags - 1),
                };
                let name = format!("{}{more}", Self::name(used));
                if used.item.tags.is_empty() {
                    Cell::Muted(name)
                } else {
                    Cell::Text(name)
                }
            }
            Column::Size => Cell::Muted(Size(used.item.size).to_string()),
            Column::Used => Cell::Muted(used.count()),
            Column::Created => Cell::Muted(show::ago(used.item.created, now)),
        }
    }

    fn verbs(_: &Used<Image>) -> Vec<Verb> {
        vec![Verb::Delete]
    }

    fn action(_: Verb, used: &Used<Image>) -> Deed {
        let tags = &used.item.tags;
        Action::RemoveImage(if tags.is_empty() {
            vec![used.item.id.clone()]
        } else {
            tags.clone()
        })
        .into()
    }

    fn question(_: Verb, used: &Used<Image>) -> (String, String) {
        let tags = match used.item.tags.len() {
            0 | 1 => String::new(),
            tags => format!("All its {tags} tags go. "),
        };
        let users = match used.by.len() {
            0 => String::new(),
            _ => format!(
                "Docker keeps it while it is used by {}. ",
                used.by.join(", ")
            ),
        };
        (
            format!("Delete the image {}?", Self::name(used)),
            format!("{tags}{users}An image you did not push has to be built again."),
        )
    }

    fn lost(_: Verb, _: &[Used<Image>]) -> String {
        "An image you did not push has to be built again.".to_owned()
    }
}

impl HasFacts for Images {
    fn place(used: &Used<Image>) -> Option<Place> {
        let name = used.item.id.clone();
        Some(Place::Image { name })
    }

    fn about(used: &Used<Image>, _: &Snapshot) -> String {
        Size(used.item.size).to_string()
    }

    fn facts(used: &Used<Image>, _: &Snapshot) -> Facts {
        let image = &used.item;
        let plain = |text: &String| (String::new(), text.clone());
        vec![
            ("Tags", image.tags.iter().map(plain).collect()),
            ("Used by", used.by.iter().map(plain).collect()),
            (
                "Image",
                vec![
                    ("Created".into(), show::ago(image.created, now())),
                    ("ID".into(), image.id.clone()),
                ],
            ),
            ("Labels", image.labels.clone().into_iter().collect()),
        ]
    }
}
