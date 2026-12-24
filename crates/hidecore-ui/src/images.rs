//! The Images section.

mod file;
mod name;
mod new;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use gpui::{App, Entity, PromptButton, PromptLevel, Window};
use hidecore_client::containers;
use hidecore_client::docker::Engine;
use hidecore_client::files::Place;
use hidecore_client::images::{self, Name};
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::model::Image;
use hidecore_client::show::{self, ImageColumn as Column, Size, Used};
use hidecore_client::unused::What;

use self::name::{For, NameForm};
use self::new::NewImage;
use crate::extra::{Does, Extra, Offer};
use crate::icons::Icon;
use crate::list::{Cell, Kind, ListEvent, Verb};
use crate::pane::{FILES, Facts, FactsPane, HasFacts, now};
use crate::store::{Deed, Store};
use crate::table::Width;
use crate::unused::Leftovers;
use crate::work::Job;

pub struct Images;

/// What an image is called where its registry matters: whole, unlike in the list.
fn whole_name(image: &Image) -> &str {
    match image.tags.first() {
        Some(tag) => tag,
        None => show::image(&image.id),
    }
}

const NO_NAME: &str = "it has no name";

/// Pulls an image of this name, for another processor than this computer's if there is
/// one to say.
fn pull(name: &Name, platform: Option<&'static str>) -> Job {
    let name = name.to_string();
    Job::new(
        format!("Pulling {name}"),
        format!("pull {name}"),
        move |sockets, worker| {
            let engine = Engine::connect(&sockets.docker)?;
            containers::pull(&engine, &sockets.docker, &name, platform, worker)
        },
    )
}

/// The question before a pull that may take a name from an image here.
fn pull_over(
    store: &Entity<Store>,
    name: &str,
    window: &mut Window,
    cx: &mut App,
) -> impl Future<Output = bool> + use<> {
    let store = store.read(cx);
    let (question, yes) = (
        store.on_it(&format!("Pull {name} again?")),
        store.on_it("Pull"),
    );
    let lost = "An image has this name already. If the registry has another one by now, the name \
                goes to that, and the one that has it stays without it.";
    let answer = window.prompt(
        PromptLevel::Info,
        &question,
        Some(lost),
        &[PromptButton::ok(yes), PromptButton::cancel("Cancel")],
        cx,
    );
    async move { answer.await == Ok(0) }
}

fn pull_again(label: &str, id: &str, name: &str) -> Offer {
    let (id, name) = (id.to_owned(), name.to_owned());
    let call = move |store: &Entity<Store>, window: &mut Window, cx: &mut App| {
        let yes = pull_over(store, &name, window, cx);
        let (store, id, name) = (store.clone(), id.clone(), name.clone());
        cx.spawn(async move |cx| {
            if !yes.await {
                return;
            }
            let job = Job::new(
                format!("Pulling {name}"),
                format!("pull {name}"),
                move |sockets, worker| {
                    let engine = Engine::connect(&sockets.docker)?;
                    images::pull_again(&engine, &sockets.docker, &id, &name, worker)
                },
            );
            store.update(cx, |store, cx| store.begin_in_sight(Images::NAME, job, cx));
        })
        .detach();
    };
    Offer::new(label.to_owned(), Does::Call(Rc::new(call))).anywhere()
}

impl Kind for Images {
    type Item = Used<Image>;
    type Column = Column;
    type Pane = FactsPane<Self>;
    type Form = NewImage;

    const NAME: &'static str = "images";
    const COLUMNS: &'static [(Column, &'static str, Width)] = &[
        (Column::Name, "Name", Width::Share),
        (Column::Size, "Size", Width::Fixed(90.)),
        (Column::Used, "Used by", Width::Fixed(130.)),
        (Column::Created, "Created", Width::Fixed(130.)),
    ];
    const MAKES: &'static str = "Pull Image";
    const ELSEWHERE: bool = true;
    const UNUSED: Option<&'static Leftovers> = Some(&Leftovers {
        what: What::Images,
        about: "No container is made of these, running or not.",
    });
    const VERBS: usize = 1;
    const HINT: &'static str = "Containers are made of images. Pull one, or build your own.";

    fn find(
        snapshot: &Snapshot,
        filter: &str,
        column: Column,
        descending: bool,
    ) -> Vec<Used<Image>> {
        show::images(snapshot, filter, column, descending)
    }

    fn all(snapshot: &Snapshot) -> Option<usize> {
        snapshot.all.images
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

    fn extras(used: &Used<Image>, snapshot: &Snapshot) -> Vec<Extra> {
        let image = &used.item;
        let name = show::image_name(image).to_owned();
        let run = Does::Tell(ListEvent::Run(name.clone()));
        let again = match &image.tags[..] {
            [tag] => pull_again("Pull Again…", &image.id, tag),
            tags => {
                let each = tags
                    .iter()
                    .map(|tag| pull_again(tag, &image.id, tag).into());
                Offer::open("Pull Again", each.collect(), NO_NAME)
            }
        };
        let edit = |label: &'static str, what: For| {
            let image = image.clone();
            Offer::edit(label, move |store, window, cx| {
                NameForm::new(store, &image, what, window, cx)
            })
            .anywhere()
        };
        let of_it = show::containers_of(image, &snapshot.containers).map(|one| {
            let event = ListEvent::Container(one.id.clone());
            Offer::new(one.name.clone(), Does::Tell(event)).into()
        });
        let of_it = Offer::open("Show Container", of_it.collect(), "no containers");
        vec![
            Offer::new("Run…", run).icon(Icon::Play).into(),
            Offer::new("Files", Does::Look(FILES))
                .icon(Icon::Folder)
                .into(),
            again.icon(Icon::Restart).into(),
            Extra::Rule,
            edit("Tag…", For::Tag).icon(Icon::Edit).into(),
            edit("Push…", For::Push).icon(Icon::ArrowUp).into(),
            file::save(image).icon(Icon::File).into(),
            Extra::Rule,
            of_it.icon(Icon::Container).into(),
        ]
    }

    fn of_page() -> Vec<Offer> {
        vec![file::load()]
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
