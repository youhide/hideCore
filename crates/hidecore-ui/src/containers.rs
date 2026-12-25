//! The Containers section.

use std::rc::Rc;

use gpui::{App, Entity, SharedString, Window};
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::model::{Container, ContainerState};
use hidecore_client::shell::Place;
use hidecore_client::show::{self, ContainerColumn as Column};
use hidecore_client::unused::What;

use hidecore_client::containers;

use crate::container::ContainerPane;
use crate::extra::{Does, Extra, Offer};
use crate::icons::Icon;
use crate::list::{Cell, Kind, ListEvent, Verb};
use crate::new_container::NewContainer;
use crate::rename::Rename;
use crate::store::{Deed, Store};
use crate::table::Width;
use crate::unused::Leftovers;

pub struct Containers;

pub const NOT_UP: &str = "it does not run";

pub fn open_page(label: impl Into<SharedString>, url: String) -> Offer {
    let open = move |_: &Entity<Store>, _: &mut Window, cx: &mut App| cx.open_url(&url);
    Offer::new(label, Does::Call(Rc::new(open)))
}

/// Opens a page in the browser, or a menu of them where there are several.
pub fn open_pages(pages: Vec<String>) -> Offer {
    const LABEL: &str = "Open in the Browser";
    if let [url] = &pages[..] {
        return open_page(LABEL, url.clone());
    }
    let each = pages.into_iter().map(|url| {
        let label = url.trim_start_matches("http://").to_owned();
        open_page(label, url).into()
    });
    Offer::open(LABEL, each.collect(), "it has no pages")
}

impl Kind for Containers {
    type Item = Container;
    type Column = Column;
    type Pane = ContainerPane;
    type Form = NewContainer;

    const NAME: &'static str = "containers";
    const COLUMNS: &'static [(Column, &'static str, Width)] = &[
        (Column::Name, "Name", Width::Share),
        (Column::State, "State", Width::Fixed(110.)),
        (Column::Image, "Image", Width::Share),
        (Column::Ports, "Ports", Width::Fixed(130.)),
        (Column::Created, "Created", Width::Fixed(120.)),
    ];
    const MAKES: &'static str = "Run an Image";
    const ELSEWHERE: bool = true;
    const UNUSED: Option<&'static Leftovers> = Some(&Leftovers {
        what: What::Containers,
        about: "These do not run.",
    });
    const VERBS: usize = 4;
    const SHELL: bool = true;
    const HINT: &'static str = "An image that is not here yet is pulled first.";

    fn find(snapshot: &Snapshot, filter: &str, column: Column, descending: bool) -> Vec<Container> {
        let mut shown = show::containers(&snapshot.containers, filter, column, descending);
        // Those of pods have a page of their own.
        shown.retain(|one| snapshot.pod_of(one).is_none());
        shown
    }

    fn all(snapshot: &Snapshot) -> Option<usize> {
        snapshot.all.containers
    }

    fn id(item: &Container) -> &str {
        &item.id
    }

    fn name(item: &Container) -> String {
        item.name.clone()
    }

    fn cell(item: &Container, column: Column, snapshot: &Snapshot, now: i64) -> Cell {
        match column {
            Column::Name => Cell::Text(item.name.clone()),
            Column::State => {
                let (text, mood) = show::state(item);
                Cell::State(text, mood)
            }
            Column::Image => Cell::MutedEnd(show::image(&item.image).to_owned()),
            Column::Ports => Cell::Muted(show::published(item, &snapshot.lost_ports)),
            Column::Created => Cell::Muted(show::ago(item.created, now)),
        }
    }

    fn verbs(item: &Container) -> Vec<Verb> {
        match item.state {
            ContainerState::Paused => vec![Verb::Resume, Verb::Stop, Verb::Delete],
            ContainerState::Running => {
                vec![Verb::Shell, Verb::Stop, Verb::Restart, Verb::Delete]
            }
            state if state.is_up() => vec![Verb::Stop, Verb::Restart, Verb::Delete],
            ContainerState::Dead => vec![Verb::Delete],
            _ => vec![Verb::Start, Verb::Delete],
        }
    }

    fn extras(item: &Container, snapshot: &Snapshot) -> Vec<Extra> {
        let id = item.id.clone();
        let mut opens = open_pages(show::pages(item, snapshot)).icon(Icon::Link);
        let up = item.state.is_up();
        if !up {
            opens.off = Some(NOT_UP.into());
        }
        let logs = Offer::new("Logs", Does::Look("Logs")).icon(Icon::File);
        let files = Offer::new("Files", Does::Look("Files")).icon(Icon::Folder);
        let mut offers = vec![opens.into(), logs.into(), files.into(), Extra::Rule];
        // One that is paused can be resumed instead.
        if item.state != ContainerState::Paused {
            let id = id.clone();
            let pause = Offer::docker(
                "Pause",
                "Pausing",
                format!("pause {}", item.name),
                move |engine| containers::pause(engine, &id),
            );
            let off = (item.state != ContainerState::Running).then(|| NOT_UP.into());
            offers.push(
                Offer {
                    off,
                    ..pause.icon(Icon::Pause)
                }
                .into(),
            );
        }
        let (one, name) = (id.clone(), item.name.clone());
        offers.push(
            Offer::edit("Rename…", move |store, window, cx| {
                Rename::new(store, one.clone(), name.clone(), window, cx)
            })
            .anywhere()
            .icon(Icon::Edit)
            .into(),
        );
        let one = item.clone();
        offers.push(
            Offer::edit("Make Again…", move |store, window, cx| {
                NewContainer::again(store, &one, window, cx)
            })
            .icon(Icon::Reset)
            .into(),
        );
        offers.push(Extra::Rule);
        let image = Does::Tell(ListEvent::Image(item.image_id.clone()));
        let is_there = snapshot.images.iter().any(|one| one.id == item.image_id);
        offers.push(
            Offer {
                off: (!is_there).then(|| "it is gone".into()),
                ..Offer::new("Show Image", image).icon(Icon::Images)
            }
            .into(),
        );
        if let Some(project) = item.project() {
            let project = Does::Tell(ListEvent::Project(project.to_owned()));
            offers.push(
                Offer::new("Show Project", project)
                    .icon(Icon::Projects)
                    .into(),
            );
        }
        offers
    }

    fn action(verb: Verb, item: &Container) -> Deed {
        let id = item.id.clone();
        let action = match verb {
            // Only a machine has a screen.
            Verb::Shell | Verb::Screen => Action::OpenShell(Place::Container(item.name.clone())),
            Verb::Start => Action::StartContainer(id),
            Verb::Resume => Action::UnpauseContainer(id),
            Verb::Stop => Action::StopContainer(id),
            Verb::Restart => Action::RestartContainer(id),
            Verb::Delete => Action::RemoveContainer(id),
            Verb::Give | Verb::TakeBack => unreachable!("only devices are given"),
        };
        action.into()
    }

    fn question(_: Verb, item: &Container) -> (String, String) {
        let running = if item.state.is_up() {
            "It runs now, and will be killed. "
        } else {
            ""
        };
        (
            format!("Delete the container {}?", item.name),
            format!(
                "{running}What it wrote outside its volumes is lost. The volumes and the image \
                 stay."
            ),
        )
    }

    fn lost(_: Verb, items: &[Container]) -> String {
        let running = items.iter().any(|item| item.state.is_up());
        let killed = if running {
            "Those that run now will be killed. "
        } else {
            ""
        };
        format!(
            "{killed}What they wrote outside their volumes is lost. The volumes and the images stay."
        )
    }
}
