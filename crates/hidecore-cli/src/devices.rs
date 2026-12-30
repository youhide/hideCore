//! `hidecore device` (ADR 0046).

use std::io;

use clap::Subcommand;
use hidecore_client::control::Client;
use hidecore_client::usb;
use hidecore_core::model::Status;
use hidecore_core::paths::Paths;
use hidecore_core::usb::{Device, NAMES, ONLY_MAC, Usb};

use crate::machines::connect;

#[derive(Subcommand)]
pub enum DeviceCommand {
    /// Lets serial ports go to Linux. Which ones, you say with `give`.
    On,
    /// Takes them all back, until it is on again.
    Off,
    /// What is plugged in, and who has it.
    List,
    /// Gives one to Linux, now and whenever it is plugged in.
    Give {
        /// Its file, its serial number or its ID, as `list` says them.
        device: String,
    },
    /// Takes it back for the programs of this computer.
    Take { device: String },
}

pub fn run(command: DeviceCommand, paths: &Paths) -> io::Result<()> {
    let mut client = connect(paths)?;
    let status = client.status()?;
    if !status.usb.can {
        return Err(io::Error::other(ONLY_MAC));
    }
    match command {
        DeviceCommand::On => {
            usb::want(&mut client, true)?;
            println!("Serial ports can go to Linux. Give it one: hidecore device give NAME");
        }
        DeviceCommand::Off => {
            usb::want(&mut client, false)?;
            println!("Serial ports stay with this computer.");
        }
        DeviceCommand::List => {
            list(&status);
        }
        DeviceCommand::Give { device } => {
            let found = find(&usb::look(&mut client)?, &device)?;
            usb::give(&mut client, &found.id, true)?;
            println!(
                "{} goes to Linux whenever it is plugged in.",
                usb::name(&found)
            );
            let now = usb::settled(&mut client, &found.id, true)?;
            if let Some(there) = now.as_ref().and_then(Device::there) {
                println!("There it is {there}");
            }
        }
        DeviceCommand::Take { device } => {
            let found = find(&usb::look(&mut client)?, &device)?;
            usb::give(&mut client, &found.id, false)?;
            usb::settled(&mut client, &found.id, false)?;
            println!("{} is this computer's again.", usb::name(&found));
        }
    }
    Ok(())
}

fn list(status: &Status) {
    let (now, engine) = (&status.usb, status.state);
    if !now.wanted {
        println!("Serial ports stay with this computer. To change that: hidecore device on");
        return;
    }
    if now.devices.is_empty() {
        println!("Nothing is plugged in.");
    }
    for device in &now.devices {
        let (state, _) = usb::state(device, Some(engine));
        println!("{}: {}", usb::name(device), first_small(state));
        let serial = Some(device.serial.clone()).filter(|serial| !serial.is_empty());
        let machines = usb::machines(device, &status.machines).join(", ");
        let about = [
            ("this computer", device.file.clone()),
            ("Linux", device.there()),
            ("serial number", serial),
            ("ID", Some(device.id.clone())),
            (
                "for machines",
                Some(machines).filter(|names| !names.is_empty()),
            ),
            ("", usb::why(device, Some(engine))),
        ];
        for (name, text) in about {
            if let Some(text) = text {
                println!("  {name:15}{text}");
            }
        }
    }
}

/// The names in Linux of those that a machine is to have, instead of `before`. They are given to
/// Linux with that.
pub fn for_machine(
    client: &mut Client,
    before: &[String],
    wanted: &[String],
) -> io::Result<Vec<String>> {
    let (links, not_given) = chosen(&usb::look(client)?, before, wanted)?;
    for id in not_given {
        usb::give(client, &id, true)?;
        usb::settled(client, &id, true)?;
    }
    Ok(links)
}

/// Their names in Linux, and the IDs of those that Linux is not given yet.
fn chosen(
    now: &Usb,
    before: &[String],
    wanted: &[String],
) -> io::Result<(Vec<String>, Vec<String>)> {
    let (mut links, mut not_given) = (Vec::new(), Vec::new());
    for means in wanted {
        // One that it has is kept, also while it is away.
        let (link, id) = if before.contains(means) {
            (means.clone(), None)
        } else {
            let found = find(now, means)?;
            let away = || io::Error::other(format!("{means} is not plugged in"));
            (
                found.link.ok_or_else(away)?,
                (!found.given).then_some(found.id),
            )
        };
        if !links.contains(&link) {
            links.push(link);
            not_given.extend(id);
        }
    }
    Ok((links, not_given))
}

/// As it is within a sentence.
fn first_small(text: &str) -> String {
    let (first, rest) = text.split_at(1);
    first.to_lowercase() + rest
}

/// The one that the user means.
fn find(now: &Usb, means: &str) -> io::Result<Device> {
    if !now.wanted {
        let off = "serial ports stay with this computer; to change that: hidecore device on";
        return Err(io::Error::other(off));
    }
    // Its name in Linux, with the folder or without.
    let means = means
        .strip_prefix(NAMES)
        .map_or(means, |name| name.trim_start_matches('/'));
    let is_it = |device: &&Device| {
        let file = device.file.as_deref();
        let short = file.and_then(|file| file.rsplit('/').next());
        let link = device.link.as_deref();
        [Some(&*device.id), Some(&*device.serial), link, file, short].contains(&Some(means))
    };
    let mut found = now.devices.iter().filter(is_it);
    match (found.next(), found.next()) {
        (Some(one), None) => Ok(one.clone()),
        (None, _) => Err(io::Error::other(format!(
            "nothing is plugged in as {means}; see: hidecore device list"
        ))),
        (Some(_), Some(_)) => Err(io::Error::other(format!(
            "more than one is called {means}; say its ID instead"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use hidecore_core::usb::At;

    use super::*;

    #[test]
    fn one_goes_by_each_of_its_names() {
        let device = |id: &str, serial: &str, file: &str| Device {
            id: id.into(),
            link: Some(format!("usb-{id}")),
            name: "Board".into(),
            maker: String::new(),
            serial: serial.into(),
            vendor: 1,
            product: 2,
            file: Some(format!("/dev/{file}")),
            given: false,
            at: At::Here,
            trouble: None,
        };
        let mut now = Usb {
            can: true,
            wanted: true,
            devices: vec![device("one", "A5", "cu.1"), device("two", "A5", "cu.2")],
        };
        for name in [
            "one",
            "cu.1",
            "/dev/cu.1",
            "usb-one",
            "/dev/serial/by-id/usb-one",
        ] {
            assert_eq!(find(&now, name).unwrap().id, "one");
        }
        let error = |now: &Usb, name| find(now, name).unwrap_err().to_string();
        assert!(error(&now, "A5").starts_with("more than one"));
        assert!(error(&now, "cu").starts_with("nothing is"));

        let names = |names: &[&str]| {
            names
                .iter()
                .map(|&name| name.into())
                .collect::<Vec<String>>()
        };
        let choose = |now: &Usb, wanted: &[&str]| chosen(now, &names(&["away"]), &names(wanted));
        now.devices[1].given = true;
        let all = choose(&now, &["cu.1", "away", "two", "one"]).unwrap();
        assert_eq!(
            all,
            (names(&["usb-one", "away", "usb-two"]), names(&["one"]))
        );
        assert!(choose(&now, &["other"]).is_err());
        now.devices[1].link = None;
        let error_of = choose(&now, &["two"]).unwrap_err().to_string();
        assert_eq!(error_of, "two is not plugged in");

        now.wanted = false;
        assert!(error(&now, "one").contains("hidecore device on"));
    }
}
