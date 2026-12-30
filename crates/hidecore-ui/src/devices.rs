//! The Devices section, which is there while serial ports can go to Linux (ADR 0046).

use gpui::{AnyElement, App, Entity};
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::usb::{self, Column};
use hidecore_core::usb::Device;

use crate::engine;
use crate::extra::{Extra, Offer};
use crate::form::NoForm;
use crate::list::{Cell, Kind, Verb};
use crate::pane::{Facts, FactsPane, HasFacts, ToCopy};
use crate::store::{Deed, Store};
use crate::table::Width;

pub struct Devices;

impl Kind for Devices {
    type Item = Device;
    type Column = Column;
    type Pane = FactsPane<Self>;
    type Form = NoForm;

    const NAME: &'static str = "devices";
    const COLUMNS: &'static [(Column, &'static str, Width)] = &[
        (Column::Name, "Name", Width::Share),
        (Column::State, "State", Width::Fixed(150.)),
        (Column::File, "On this computer", Width::Fixed(230.)),
    ];
    const VERBS: usize = 1;
    const HINT: &'static str =
        "A board or serial adapter shows up here when you plug it in. Other USB devices do not.";

    fn find(snapshot: &Snapshot, filter: &str, column: Column, descending: bool) -> Vec<Device> {
        usb::devices(snapshot, filter, column, descending)
    }

    /// Docker is not asked for them, and the engine need not run.
    fn is_known(snapshot: &Snapshot) -> bool {
        snapshot.engine.is_some()
    }

    fn instead(store: &Entity<Store>, cx: &App) -> Option<AnyElement> {
        engine::instead_of_list(store, cx)
    }

    fn id(device: &Device) -> &str {
        &device.id
    }

    fn name(device: &Device) -> String {
        usb::name(device)
    }

    fn cell(device: &Device, column: Column, snapshot: &Snapshot, _: i64) -> Cell {
        match column {
            Column::Name if device.file.is_none() => Cell::Muted(usb::name(device)),
            Column::Name => Cell::Text(usb::name(device)),
            Column::State => {
                let (text, mood) = usb::state(device, snapshot.engine);
                Cell::State(text.to_owned(), mood)
            }
            Column::File => Cell::MutedEnd(device.file.clone().unwrap_or_default()),
        }
    }

    fn verbs(device: &Device) -> Vec<Verb> {
        match device.given {
            true => vec![Verb::TakeBack],
            false => vec![Verb::Give],
        }
    }

    fn extras(device: &Device, _: &Snapshot) -> Vec<Extra> {
        let there = device.there().into_iter();
        let there = there.map(|name| Offer::copy("Copy Its Name in Linux", name).into());
        there.collect()
    }

    fn action(verb: Verb, device: &Device) -> Deed {
        Action::GiveDevice(device.id.clone(), verb == Verb::Give).into()
    }

    fn question(_: Verb, _: &Device) -> (String, String) {
        unreachable!("nothing is lost")
    }

    fn lost(_: Verb, _: &[Device]) -> String {
        unreachable!("nothing is lost")
    }
}

impl HasFacts for Devices {
    fn about(device: &Device, _: &Snapshot) -> String {
        device.maker.clone()
    }

    fn facts(device: &Device, snapshot: &Snapshot) -> Facts {
        let (state, _) = usb::state(device, snapshot.engine);
        let why = usb::why(device, snapshot.engine);
        let machines = usb::machines(device, &snapshot.machines);
        vec![
            (
                "Now",
                vec![
                    ("State".into(), state.into()),
                    ("Why".into(), why.unwrap_or_default()),
                    ("For machines".into(), machines.join(", ")),
                    (
                        "On this computer".into(),
                        device.file.clone().unwrap_or_default(),
                    ),
                ],
            ),
            (
                "Device",
                vec![
                    ("Maker".into(), device.maker.clone()),
                    ("Serial number".into(), device.serial.clone()),
                    ("USB ID".into(), usb::numbers(device)),
                ],
            ),
        ]
    }

    fn to_copy(device: &Device, _: &Snapshot) -> Option<ToCopy> {
        Some(ToCopy {
            title: "Give it to a container or a machine",
            about: "A Linux machine gets it on the machine's own page. For a container, name it \
                    with docker run --device, or under devices in a Compose file. Its name in \
                    Linux stays the same each time that you plug it in. While a program there has \
                    it open, none on this computer can."
                .to_owned(),
            texts: vec![device.there()?],
        })
    }
}

#[cfg(test)]
mod tests {
    use hidecore_core::model::EngineState;
    use hidecore_core::usb::At;

    use super::*;

    #[test]
    fn it_is_given_and_taken_back_by_its_id() {
        let mut device = Device {
            id: "usb-Maker_Board_1-if00 cu.usbserial-1".into(),
            link: Some("usb-Maker_Board_1-if00".into()),
            name: "Board".into(),
            maker: "Maker".into(),
            serial: String::new(),
            vendor: 1,
            product: 2,
            file: Some("/dev/cu.usbserial-1".into()),
            given: false,
            at: At::Here,
            trouble: None,
        };
        let asked = |device: &Device| match Devices::action(Devices::verbs(device)[0], device) {
            Deed::Action(Action::GiveDevice(id, given)) => (id, given),
            _ => panic!("another deed"),
        };
        assert_eq!(asked(&device), (device.id.clone(), true));
        assert!(
            Devices::to_copy(&device, &Snapshot::default()).is_none(),
            "it has no name there"
        );
        device.given = true;
        device.at = At::Linux { open: false };
        assert_eq!(asked(&device), (device.id.clone(), false));
        let there = "/dev/serial/by-id/usb-Maker_Board_1-if00";
        assert_eq!(
            Devices::to_copy(&device, &Snapshot::default())
                .unwrap()
                .texts,
            [there]
        );
    }

    #[test]
    fn they_are_known_while_the_engine_sleeps() {
        let mut now = Snapshot::default();
        assert!(!Devices::is_known(&now), "nobody was asked");
        now.engine = Some(EngineState::Stopped);
        assert!(Devices::is_known(&now));
    }
}
