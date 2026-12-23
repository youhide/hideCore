//! The Containers section.

use hidecore_client::live::{Action, Snapshot};
use hidecore_client::model::{Container, ContainerState};
use hidecore_client::shell::Place;
use hidecore_client::show::{self, ContainerColumn as Column};
use hidecore_client::unused::What;

use crate::container::ContainerPane;
use crate::form::NoForm;
use crate::list::{Cell, Kind, Verb};
use crate::store::Deed;
use crate::table::Width;
use crate::unused::Leftovers;

pub struct Containers;

impl Kind for Containers {
    type Item = Container;
    type Column = Column;
    type Pane = ContainerPane;
    type Form = NoForm;

    const NAME: &'static str = "containers";
    const COLUMNS: &'static [(Column, &'static str, Width)] = &[
        (Column::Name, "Name", Width::Share),
        (Column::State, "State", Width::Fixed(110.)),
        (Column::Image, "Image", Width::Share),
        (Column::Ports, "Ports", Width::Fixed(130.)),
        (Column::Created, "Created", Width::Fixed(120.)),
    ];
    const UNUSED: Option<&'static Leftovers> = Some(&Leftovers {
        what: What::Containers,
        about: "These do not run.",
    });
    const VERBS: usize = 4;
    const SHELL: bool = true;
    const HINT: &'static str = "Try: docker run -d -p 8080:80 nginx";

    fn find(snapshot: &Snapshot, filter: &str, column: Column, descending: bool) -> Vec<Container> {
        show::containers(&snapshot.containers, filter, column, descending)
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

    fn action(verb: Verb, item: &Container) -> Deed {
        let id = item.id.clone();
        let action = match verb {
            Verb::Shell => Action::OpenShell(Place::Container(item.name.clone())),
            Verb::Start => Action::StartContainer(id),
            Verb::Resume => Action::UnpauseContainer(id),
            Verb::Stop => Action::StopContainer(id),
            Verb::Restart => Action::RestartContainer(id),
            Verb::Delete => Action::RemoveContainer(id),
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
