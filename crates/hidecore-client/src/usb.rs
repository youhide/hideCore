//! What is plugged into this computer, for Linux (ADR 0046): in words, and what can be done with it.

use std::cmp::Ordering;
use std::io;
use std::time::{Duration, Instant};

use hidecore_core::machine::Machine;
use hidecore_core::model::EngineState;
use hidecore_core::protocol::ClientMessage;
use hidecore_core::usb::{At, Device, Usb};

use crate::control::Client;
use crate::live::Snapshot;
use crate::show::{Mood, finds, natural, sort};

/// How this computer is called where a device is told to be on it.
const HERE: &str = if cfg!(target_os = "macos") {
    "On this Mac"
} else {
    "On this computer"
};

/// How long Linux may take to have one, and how often it is looked at meanwhile.
const PATIENCE: Duration = Duration::from_secs(10);
const OFTEN: Duration = Duration::from_millis(50);

/// Whether serial ports can go to Linux at all.
pub fn want(client: &mut Client, on: bool) -> io::Result<()> {
    client.done(&ClientMessage::WantUsb { on })
}

/// Gives one to Linux, now and whenever it is plugged in, or takes it back.
pub fn give(client: &mut Client, id: &str, given: bool) -> io::Result<()> {
    client.done(&ClientMessage::GiveDevice {
        id: id.to_owned(),
        given,
    })
}

/// Waits until it is as [`give`] asked, so that a container can have the port right after, or a
/// program of this computer. Not for long, and not for one that is unplugged or a Linux that does not
/// run. Returns the device as it is then.
pub fn settled(client: &mut Client, id: &str, given: bool) -> io::Result<Option<Device>> {
    let end = Instant::now() + PATIENCE;
    loop {
        let status = client.status()?;
        let device = status.usb.devices.into_iter().find(|one| one.id == id);
        let is_going =
            |one: &Device| one.given != given || state(one, Some(status.state)).1 == Mood::Going;
        if !device.as_ref().is_some_and(is_going) || Instant::now() > end {
            return Ok(device);
        }
        std::thread::sleep(OFTEN);
    }
}

pub fn look(client: &mut Client) -> io::Result<Usb> {
    Ok(client.status()?.usb)
}

/// Those that Linux has: as long as there are any, the engine does not go to sleep.
pub fn in_linux(usb: &Usb) -> impl Iterator<Item = &Device> {
    usb.devices.iter().filter(|device| device.there().is_some())
}

/// Who has it, in a few words.
pub fn state(device: &Device, engine: Option<EngineState>) -> (&'static str, Mood) {
    match device.at {
        At::Linux { open: true } => ("In use in Linux", Mood::Good),
        At::Linux { .. } => ("In Linux", Mood::Good),
        At::Here if device.file.is_none() => ("Not plugged in", Mood::Quiet),
        At::Here if !device.given => (HERE, Mood::Quiet),
        At::Here if device.trouble.is_some() => ("Not in Linux", Mood::Bad),
        At::Here if engine.is_some_and(EngineState::is_up) => ("Going to Linux", Mood::Going),
        At::Here => ("Waits for Linux", Mood::Waiting),
    }
}

/// What [`state`] leaves open, if anything.
pub fn why(device: &Device, engine: Option<EngineState>) -> Option<String> {
    let text = match (&device.at, &device.trouble) {
        (At::Here, _) if device.file.is_none() => {
            "Linux has it again as soon as it is plugged in.".to_owned()
        }
        (At::Here, Some(why)) if device.given => {
            let mut rest = why.trim_end_matches('.').chars();
            let first = rest.next().unwrap_or('?').to_uppercase();
            format!("{first}{}. hideCore tries again by itself.", rest.as_str())
        }
        (At::Here, None) if device.given && !engine.is_some_and(EngineState::is_up) => {
            "Linux has it when hideCore runs the next time.".to_owned()
        }
        // It went well since.
        _ => return None,
    };
    Some(text)
}

/// The Linux machines that it was chosen for, also while it is away.
pub fn machines<'a>(device: &Device, machines: &'a [Machine]) -> Vec<&'a str> {
    // Without a name in Linux it is not plugged in, and its ID is all there is to go by.
    let link = device.link.as_ref().unwrap_or(&device.id);
    let have = machines
        .iter()
        .filter(|one| one.choices.devices.contains(link));
    have.map(|one| one.name.as_str()).collect()
}

/// One that a machine can have, or that was chosen for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// Its name in Linux.
    pub link: String,
    pub chosen: bool,
    /// None for one that is not plugged in.
    pub device: Option<Device>,
}

/// What there is to choose for a machine that has `chosen`: those that are plugged in, and after
/// them its own that are not.
pub fn choices(usb: &Usb, chosen: &[String]) -> Vec<Choice> {
    let there = usb.devices.iter().filter_map(|device| {
        let link = device.link.clone()?;
        Some(Choice {
            chosen: chosen.contains(&link),
            link,
            device: Some(device.clone()),
        })
    });
    let mut all: Vec<_> = there.collect();
    for link in chosen {
        if all.iter().all(|one| one.link != *link) {
            all.push(Choice {
                link: link.clone(),
                chosen: true,
                device: None,
            });
        }
    }
    all
}

/// The IDs of those that Linux has to be given for a machine that had `before` and is to have
/// `now`. One that the user took back since stays where it is.
pub fn to_give(usb: &Usb, before: &[String], now: &[String]) -> Vec<String> {
    let new = |device: &&Device| {
        let link = device.link.as_ref();
        !device.given && link.is_some_and(|link| now.contains(link) && !before.contains(link))
    };
    let new = usb.devices.iter().filter(new);
    new.map(|device| device.id.clone()).collect()
}

/// The numbers of its maker and product, as `lsusb` has them.
pub fn numbers(device: &Device) -> String {
    match (device.vendor, device.product) {
        (0, 0) => String::new(),
        (vendor, product) => format!("{vendor:04x}:{product:04x}"),
    }
}

/// How it is called where there is one line for it. Not every one says who it is.
pub fn name(device: &Device) -> String {
    match device.name.trim() {
        "" => format!("Serial port {}", numbers(device)),
        name => name.to_owned(),
    }
}

/// A column to order devices by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Name,
    State,
    File,
}

/// Those `filter` finds, in the order of `column`.
pub fn devices(snapshot: &Snapshot, filter: &str, column: Column, descending: bool) -> Vec<Device> {
    let all = snapshot.usb.devices.iter();
    let mut shown: Vec<_> = all
        .filter(|device| {
            let texts = [
                name(device),
                device.maker.clone(),
                device.serial.clone(),
                numbers(device),
                device.file.clone().unwrap_or_default(),
                state(device, snapshot.engine).0.to_owned(),
            ];
            finds(filter, &texts)
        })
        .cloned()
        .collect();
    let file = |device: &Device| device.file.clone().unwrap_or_default();
    sort(
        &mut shown,
        descending,
        |one, other| match column {
            Column::Name => Ordering::Equal,
            Column::State => {
                let rank = |device: &Device| (!device.given, device.file.is_none());
                rank(one).cmp(&rank(other))
            }
            Column::File => natural(&file(one), &file(other)),
        },
        |one, other| natural(&name(one), &name(other)).then_with(|| one.id.cmp(&other.id)),
    );
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::show;

    fn device(given: bool, at: At) -> Device {
        Device {
            id: "usb-Maker_Board_1-if00".into(),
            link: Some("usb-Maker_Board_1-if00".into()),
            name: "Board".into(),
            maker: "Maker".into(),
            serial: "1".into(),
            vendor: 0x0403,
            product: 0x6001,
            file: Some("/dev/cu.usbserial-1".into()),
            given,
            at,
            trouble: None,
        }
    }

    #[test]
    fn it_says_who_has_it() {
        let up = Some(EngineState::Running);
        let there = |open| At::Linux { open };
        assert_eq!(state(&device(false, At::Here), up).0, HERE);
        assert_eq!(state(&device(true, there(false)), up).0, "In Linux");
        assert_eq!(state(&device(true, there(true)), up).0, "In use in Linux");
        let mut one = device(true, At::Here);
        assert_eq!(state(&one, up).0, "Going to Linux");
        assert_eq!(why(&one, up), None);
        assert_eq!(state(&one, Some(EngineState::Stopped)).0, "Waits for Linux");
        assert!(why(&one, None).unwrap().starts_with("Linux has it when"));
        one.trouble = Some("another program on this computer had it open".into());
        assert_eq!(state(&one, up), ("Not in Linux", Mood::Bad));
        let text = why(&one, up).unwrap();
        assert_eq!(
            text,
            "Another program on this computer had it open. hideCore tries again by itself."
        );
        let mut now = Snapshot::default();
        now.usb.devices = vec![device(true, there(false))];
        assert_eq!(show::what_stops(&now), None);
        now.usb.devices[0].at = there(true);
        assert_eq!(show::what_stops(&now).unwrap(), "what uses Board");
        // There again, it is no news any more.
        one.at = there(false);
        assert_eq!(why(&one, up), None);
        one.at = At::Here;
        one.file = None;
        assert_eq!(state(&one, up).0, "Not plugged in");
    }

    #[test]
    fn a_machine_keeps_what_is_pulled_out() {
        let (mine, other) = ("usb-Maker_Board_1-if00", "usb-Away-if00");
        let mut usb = Usb {
            can: true,
            wanted: true,
            devices: vec![device(false, At::Here)],
        };
        let names = |names: &[&str]| names.iter().map(|&one| one.to_owned()).collect::<Vec<_>>();
        let shown = |usb: &Usb, chosen: &[&str]| {
            let all = choices(usb, &names(chosen)).into_iter();
            all.map(|one| (one.link, one.chosen, one.device.is_some()))
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(&usb, &[]), [(mine.to_owned(), false, true)]);
        let both = [
            (mine.to_owned(), true, true),
            (other.to_owned(), true, false),
        ];
        assert_eq!(shown(&usb, &[other, mine]), both);

        // Chosen, it goes to Linux too, but not what was taken back since.
        assert_eq!(to_give(&usb, &[], &names(&[mine])), [mine]);
        assert!(to_give(&usb, &names(&[mine]), &names(&[mine, other])).is_empty());
        usb.devices[0].given = true;
        assert!(to_give(&usb, &[], &names(&[mine])).is_empty());

        usb.devices[0].file = None;
        usb.devices[0].link = None;
        assert_eq!(shown(&usb, &[mine]), [(mine.to_owned(), true, false)]);
    }

    #[test]
    fn they_are_found_by_all_that_tells_them_apart() {
        let mut other = device(false, At::Here);
        other.id = "usb-1a86_7523-if00-port0".into();
        (other.name, other.maker) = (String::new(), String::new());
        (other.vendor, other.product) = (0x1a86, 0x7523);
        let mut snapshot = Snapshot::default();
        snapshot.usb.devices = vec![other, device(true, At::Here)];
        let found = |filter: &str| {
            let found = devices(&snapshot, filter, Column::Name, false);
            found.iter().map(name).collect::<Vec<_>>()
        };
        assert_eq!(found(""), ["Board", "Serial port 1a86:7523"]);
        assert_eq!(found("7523"), ["Serial port 1a86:7523"]);
        assert_eq!(found("maker"), ["Board"]);
    }
}
