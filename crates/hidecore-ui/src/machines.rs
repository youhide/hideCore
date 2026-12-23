//! The Machines section.

use hidecore_client::live::{Action, Snapshot};
use hidecore_client::shell::Place;
use hidecore_client::show::{self, MachineColumn as Column};
use hidecore_core::config::Config;
use hidecore_core::machine::Machine;

use crate::list::{Cell, Kind, Verb};
use crate::machine::MachinePane;
use crate::new_machine::NewMachine;
use crate::store::Deed;
use crate::table::Width;

pub struct Machines;

/// What the daemon goes by, which may not be what the file says by now.
pub fn config(snapshot: &Snapshot) -> Config {
    let text = snapshot.config.as_deref();
    text.and_then(|text| Config::parse(text).ok())
        .unwrap_or_default()
}

impl Kind for Machines {
    type Item = Machine;
    type Column = Column;
    type Pane = MachinePane;
    type Form = NewMachine;

    const NAME: &'static str = "machines";
    const COLUMNS: &'static [(Column, &'static str, Width)] = &[
        (Column::Name, "Name", Width::Share),
        (Column::State, "State", Width::Fixed(110.)),
        (Column::System, "System", Width::Share),
        (Column::Use, "In use by", Width::Fixed(130.)),
        (Column::Ports, "Ports", Width::Fixed(130.)),
    ];
    const MAKES: Option<&'static str> = Some("New Machine");
    const VERBS: usize = 4;
    const SHELL: bool = true;
    const HINT: &'static str = "Each is a Linux system of its own, with your files.";

    fn find(snapshot: &Snapshot, filter: &str, column: Column, descending: bool) -> Vec<Machine> {
        show::machines(&snapshot.machines, filter, column, descending)
    }

    fn id(item: &Machine) -> &str {
        &item.name
    }

    fn name(item: &Machine) -> String {
        item.name.clone()
    }

    fn cell(item: &Machine, column: Column, snapshot: &Snapshot, _: i64) -> Cell {
        match column {
            Column::Name => Cell::Text(item.name.clone()),
            Column::State => {
                let (text, mood) = show::machine_state(item);
                Cell::State(text.to_owned(), mood)
            }
            Column::System => Cell::Muted(show::system(item)),
            Column::Use => {
                let sleep = config(snapshot).machines.sleep;
                Cell::Muted(show::machine_use(item, sleep))
            }
            Column::Ports => Cell::Muted(show::machine_ports(item)),
        }
    }

    fn verbs(item: &Machine) -> Vec<Verb> {
        if item.running {
            vec![Verb::Shell, Verb::Stop, Verb::Restart, Verb::Delete]
        } else {
            // A shell starts it.
            vec![Verb::Shell, Verb::Start, Verb::Delete]
        }
    }

    fn action(verb: Verb, item: &Machine) -> Deed {
        let name = item.name.clone();
        let action = match verb {
            Verb::Shell => Action::OpenShell(Place::Machine(name)),
            Verb::Start | Verb::Resume => Action::StartMachine(name),
            Verb::Stop => Action::StopMachine(name),
            Verb::Restart => Action::RestartMachine(name),
            Verb::Delete => Action::DeleteMachine(name),
        };
        action.into()
    }

    fn question(_: Verb, item: &Machine) -> (String, String) {
        let running = if item.running {
            "It runs now, and will be stopped. "
        } else {
            ""
        };
        (
            format!("Delete the machine {}?", item.name),
            format!(
                "{running}Everything in it is lost: its programs, its settings and the files in \
                 its own home. This computer's folders that it sees stay as they are."
            ),
        )
    }

    fn lost(_: Verb, items: &[Machine]) -> String {
        let running = items.iter().any(|item| item.running);
        let stopped = if running {
            "Those that run now will be stopped. "
        } else {
            ""
        };
        format!(
            "{stopped}Everything in them is lost: their programs, their settings and the files in \
             their own homes. This computer's folders that they see stay as they are."
        )
    }

    /// The daemon knows them also while the VM is stopped.
    fn is_known(snapshot: &Snapshot) -> bool {
        snapshot.engine.is_some()
    }
}
