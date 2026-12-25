//! `hidecore device` (ADR 0046).

use std::io;

use clap::Subcommand;
use hidecore_client::usb;
use hidecore_core::model::EngineState;
use hidecore_core::paths::Paths;
use hidecore_core::usb::{Device, Usb};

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
            let status = client.status()?;
            list(&status.usb, status.state);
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

fn list(now: &Usb, engine: EngineState) {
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
        let about = [
            ("this computer", device.file.clone()),
            ("Linux", device.there()),
            ("serial number", serial),
            ("ID", Some(device.id.clone())),
            ("", usb::why(device, Some(engine))),
        ];
        for (name, text) in about {
            if let Some(text) = text {
                println!("  {name:15}{text}");
            }
        }
    }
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
    let is_it = |device: &&Device| {
        let file = device.file.as_deref();
        let short = file.and_then(|file| file.rsplit('/').next());
        [Some(&*device.id), Some(&*device.serial), file, short].contains(&Some(means))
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
        for name in ["one", "cu.1", "/dev/cu.1"] {
            assert_eq!(find(&now, name).unwrap().id, "one");
        }
        let error = |now: &Usb, name| find(now, name).unwrap_err().to_string();
        assert!(error(&now, "A5").starts_with("more than one"));
        assert!(error(&now, "cu").starts_with("nothing is"));
        now.wanted = false;
        assert!(error(&now, "one").contains("hidecore device on"));
    }
}
