//! The Machines section.

use std::path::Path;
use std::rc::Rc;

use gpui::{App, AppContext, ClipboardItem, Entity, PromptButton, PromptLevel, Window};
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::shell::Place;
use hidecore_client::show::{self, AnyMachine, MachineColumn as Column};
use hidecore_client::{machines, ssh};
use hidecore_core::computer::{Computer, Order};
use hidecore_core::config::Config;
use hidecore_core::machine::Machine;
use hidecore_core::paths::Paths;

use crate::computer::{self, AnyPane};
use crate::containers::{NOT_UP, open_pages};
use crate::extra::{Does, Extra, Offer};
use crate::icons::Icon;
use crate::list::{Cell, Kind, Verb};
use crate::new_machine::NewMachine;
use crate::pane::FILES;
use crate::snapshots::Purpose;
use crate::store::{Deed, Store};
use crate::table::Width;

pub struct Machines;

/// What the daemon goes by, which may not be what the file says by now.
pub fn config(snapshot: &Snapshot) -> Config {
    let text = snapshot.config.as_deref();
    text.and_then(Config::of_engine).unwrap_or_default()
}

/// This computer's folders that a machine sees: its own list, or that of the settings.
pub fn folders(machine: &Machine, snapshot: &Snapshot) -> Vec<String> {
    let home = std::env::home_dir().unwrap_or_default();
    machines::folders(machine, &config(snapshot), &home)
}

/// Opens a folder of this computer that a machine sees, or says that it is not there: the
/// system would do nothing. A disk that sleeps or is far away does not hold up the window.
fn open_shared(path: String) -> Offer {
    let folder: Rc<Path> = Path::new(&path).into();
    let open = move |_: &Entity<Store>, window: &mut Window, cx: &mut App| {
        let folder = folder.to_path_buf();
        let there = cx.background_spawn({
            let folder = folder.clone();
            async move { folder.is_dir() }
        });
        window
            .spawn(cx, async move |cx| {
                let there = there.await;
                let _ = cx.update(|window, cx| {
                    if there {
                        return cx.open_with_system(&folder);
                    }
                    let what = format!("{} is not here", folder.display());
                    let why = "It may be on a disk that is not connected. The machine sees it \
                               again when it starts with the folder there.";
                    let ok = [PromptButton::cancel("OK")];
                    let read = window.prompt(PromptLevel::Info, &what, Some(why), &ok, cx);
                    cx.spawn(async move |_| read.await).detach();
                });
            })
            .detach();
    };
    Offer::new(path, Does::Call(Rc::new(open)))
}

/// The user's configuration of `ssh`, for who has a home folder.
fn ssh_config() -> Option<ssh::Config> {
    let (paths, home) = Paths::current().zip(std::env::home_dir())?;
    Some(ssh::Config::new(&home, &paths.data_dir))
}

/// Puts the command in the clipboard. While `ssh` does not know the machines, which
/// `missing` is the configuration for, it asks first whether to add the line for it.
fn ssh_offer(machine: &Machine, missing: Option<ssh::Config>) -> Offer {
    let command = show::ssh_command(&machine.name);
    let Some(config) = missing else {
        return Offer::copy("Copy ssh Command", command).icon(Icon::Link);
    };
    let config = Rc::new(config);
    let ask = move |store: &Entity<Store>, window: &mut Window, cx: &mut App| {
        let detail = format!(
            "With one more line at the top of ~/.ssh/config, {command} reaches it, and so do \
             scp, git and editors:\n{}",
            config.line()
        );
        let answers = [
            PromptButton::ok("Add the Line"),
            PromptButton::cancel("Cancel"),
        ];
        let question = "Let ssh know the machines?";
        let answer = window.prompt(PromptLevel::Info, question, Some(&detail), &answers, cx);
        let (store, config, command) = (store.clone(), config.clone(), command.clone());
        window
            .spawn(cx, async move |cx| {
                if answer.await != Ok(0) {
                    return;
                }
                let done = config.set_up();
                let _ = cx.update(|window, cx| match done {
                    Ok(()) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(command));
                        // The pane beside the list goes by it, too.
                        store.update(cx, |_, cx| cx.notify());
                    }
                    Err(error) => {
                        let ok = [PromptButton::cancel("OK")];
                        let why = error.to_string();
                        let what = "Could not change ~/.ssh/config";
                        let read = window.prompt(PromptLevel::Critical, what, Some(&why), &ok, cx);
                        cx.spawn(async move |_| read.await).detach();
                    }
                });
            })
            .detach();
    };
    Offer::new("Copy ssh Command…", Does::Call(Rc::new(ask))).icon(Icon::Link)
}

/// That the snapshots go with their machines, for a question.
fn with_snapshots(items: &[Machine]) -> String {
    match items.iter().map(|item| item.snapshots.len()).sum() {
        0 => String::new(),
        1 => " So is the snapshot.".to_owned(),
        count => format!(" So are the {count} snapshots."),
    }
}

/// What can be done to a Linux machine now.
pub fn verbs(machine: &Machine) -> Vec<Verb> {
    if machine.running {
        vec![Verb::Shell, Verb::Stop, Verb::Restart, Verb::Delete]
    } else {
        // A shell starts it.
        vec![Verb::Shell, Verb::Start, Verb::Delete]
    }
}

/// Pulls the plug of one that is on, after a question.
fn cut_offer(computer: &Computer) -> Option<Extra> {
    computer.now.filter(|now| now.on)?;
    let name = computer.name.clone();
    let cut = move |store: &Entity<Store>, window: &mut Window, cx: &mut App| {
        computer::cut(store, &name, window, cx);
    };
    let mut offer = Offer::new("Cut the Power…", Does::Call(Rc::new(cut)));
    offer.losing = true;
    Some(offer.into())
}

impl Kind for Machines {
    type Item = AnyMachine;
    type Column = Column;
    type Pane = AnyPane;
    type Form = NewMachine;

    const NAME: &'static str = "machines";
    const COLUMNS: &'static [(Column, &'static str, Width)] = &[
        (Column::Name, "Name", Width::Share),
        (Column::State, "State", Width::Fixed(110.)),
        (Column::System, "System", Width::Share),
        (Column::Use, "In use by", Width::Fixed(130.)),
        (Column::Ports, "Ports", Width::Fixed(130.)),
    ];
    const MAKES: &'static str = "New Machine";
    const VERBS: usize = 4;
    const SHELL: bool = true;
    const HINT: &'static str = "Each is a Linux system of its own, with your files.";

    fn missing(snapshot: &Snapshot) -> Option<String> {
        let trouble = snapshot.machines_trouble.as_ref()?;
        Some(machines::missing(trouble))
    }

    fn find(
        snapshot: &Snapshot,
        filter: &str,
        column: Column,
        descending: bool,
    ) -> Vec<AnyMachine> {
        show::machines(snapshot, filter, column, descending)
    }

    fn id(item: &AnyMachine) -> &str {
        item.name()
    }

    fn name(item: &AnyMachine) -> String {
        item.name().to_owned()
    }

    fn cell(item: &AnyMachine, column: Column, snapshot: &Snapshot, _: i64) -> Cell {
        match column {
            Column::Name => Cell::Text(item.name().to_owned()),
            Column::State => {
                let (text, mood) = item.state();
                Cell::State(text.to_owned(), mood)
            }
            Column::System => Cell::Muted(item.system()),
            Column::Use => {
                let sleep = config(snapshot).machines.sleep;
                Cell::Muted(item.used(sleep))
            }
            Column::Ports => Cell::Muted(item.ports()),
        }
    }

    fn verbs(item: &AnyMachine) -> Vec<Verb> {
        match item {
            AnyMachine::Linux(machine) => verbs(machine),
            AnyMachine::Whole(computer) => computer::verbs(computer),
        }
    }

    fn extras(item: &AnyMachine, snapshot: &Snapshot) -> Vec<Extra> {
        let item = match item {
            AnyMachine::Linux(machine) => machine,
            AnyMachine::Whole(computer) => return cut_offer(computer).into_iter().collect(),
        };
        let folders = folders(item, snapshot).into_iter();
        let folders = folders.map(|path| open_shared(path).into());
        let mut opens = open_pages(show::machine_pages(item, snapshot)).icon(Icon::Link);
        if !item.running {
            opens.off = Some(NOT_UP.into());
        }
        let missing = ssh_config().filter(|config| !config.is_set_up().unwrap_or(false));
        vec![
            opens.into(),
            Offer::new("Files", Does::Look(FILES))
                .icon(Icon::Folder)
                .into(),
            Offer::open("Open Shared Folder", folders.collect(), "it sees none")
                .icon(Icon::Folder)
                .into(),
            ssh_offer(item, missing).into(),
            Extra::Rule,
            Purpose::Take.offer("Take a Snapshot…", &item.name).into(),
            Purpose::Second(None)
                .offer("Duplicate…", &item.name)
                .icon(Icon::Copy)
                .into(),
        ]
    }

    fn action(verb: Verb, item: &AnyMachine) -> Deed {
        let name = item.name().to_owned();
        if let AnyMachine::Whole(_) = item {
            return match verb {
                Verb::Stop => Action::OrderComputer(name, Order::TurnOff),
                Verb::Delete => Action::DeleteComputer(name),
                _ => Action::OrderComputer(name, Order::Show),
            }
            .into();
        }
        let action = match verb {
            // Only a whole computer has a screen.
            Verb::Shell | Verb::Screen => Action::OpenShell(Place::Machine(name)),
            Verb::Start | Verb::Resume => Action::StartMachine(name),
            Verb::Stop => Action::StopMachine(name),
            Verb::Restart => Action::RestartMachine(name),
            Verb::Delete => Action::DeleteMachine(name),
            Verb::Give | Verb::TakeBack => unreachable!("only devices are given"),
        };
        action.into()
    }

    fn question(_: Verb, item: &AnyMachine) -> (String, String) {
        let item = match item {
            AnyMachine::Linux(machine) => machine,
            AnyMachine::Whole(computer) => {
                return (
                    format!("Delete the machine {}?", computer.name),
                    "Its disk is deleted, with everything in it: its programs, its settings and \
                     its files."
                        .to_owned(),
                );
            }
        };
        let running = if item.running {
            "It runs now, and will be stopped. "
        } else {
            ""
        };
        (
            format!("Delete the machine {}?", item.name),
            format!(
                "{running}Everything in it is lost: its programs, its settings and the files in \
                 its own home.{} This computer's folders that it sees stay as they are.",
                with_snapshots(std::slice::from_ref(item))
            ),
        )
    }

    fn lost(_: Verb, items: &[AnyMachine]) -> String {
        let linux = items.iter().filter_map(|item| match item {
            AnyMachine::Linux(machine) => Some(machine.clone()),
            AnyMachine::Whole(_) => None,
        });
        let items: Vec<_> = linux.collect();
        let running = items.iter().any(|item| item.running);
        let stopped = if running {
            "Those that run now will be stopped. "
        } else {
            ""
        };
        format!(
            "{stopped}Everything in them is lost: their programs, their settings and the files in \
             their own homes.{} This computer's folders that they see stay as they are.",
            with_snapshots(&items)
        )
    }

    fn refused(item: &AnyMachine) -> Vec<(Verb, &'static str)> {
        match item {
            AnyMachine::Whole(computer) if computer.now.is_some() => {
                vec![(Verb::Delete, "it is on")]
            }
            _ => Vec::new(),
        }
    }

    /// The daemon knows them also while the VM is stopped.
    fn is_known(snapshot: &Snapshot) -> bool {
        snapshot.engine.is_some()
    }
}

#[cfg(test)]
mod tests;
