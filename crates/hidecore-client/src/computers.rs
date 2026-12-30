//! Whole computers (ADR 0042): shown, turned off, changed and deleted.

use std::io::{self, ErrorKind, Read, Write};
use std::time::{Duration, Instant};

use hidecore_core::computer::{Choices, Computer, Kept, NewComputer, Now, Order, Trouble};
use hidecore_core::machine::{Progress, check_name};
use hidecore_core::paths::Paths;
use hidecore_core::protocol::{ClientMessage, FrameDecoder, encode};
use hidecore_platform::ipc::BlockingStream;

use crate::control::Client;

/// What the computer that they run on is called.
pub const HERE: &str = if cfg!(target_os = "macos") {
    "this Mac"
} else {
    "this computer"
};

/// Said where one is chosen that takes `memory`.
pub fn takes(memory: u64) -> String {
    format!(
        "It takes {} GB of {HERE}'s memory while it runs.",
        memory >> 30
    )
}

/// Said where one can be made.
pub const WHOLE: &str = "A whole computer of its own, with its desktop in a window. Its system is \
                         fetched first, some gigabytes, and its disk can take up to 64 GB.";

/// What a new one gets on a computer with so many processors.
pub fn choices(cpus: usize) -> Choices {
    Choices {
        cpus: (cpus / 2).max(2) as u32,
        memory: 4 << 30,
        sharp: false,
    }
}

/// One to make, with hideOS and its desktop.
pub fn new(name: &str, choices: Choices) -> io::Result<NewComputer> {
    check_name(name).map_err(io::Error::other)?;
    Ok(NewComputer {
        name: name.to_owned(),
        kept: Kept {
            system: HIDEOS.to_owned(),
            edition: "workstation".to_owned(),
            choices,
        },
    })
}

/// What the system is called where one is asked for.
pub const HIDEOS: &str = "hideos";

/// Before the plug is pulled of one that does not turn off.
pub const CUT: &str = "It ends at once, as a computer does without power. What its programs have \
                       not saved is lost.";

/// Makes one and tells how it goes, until it can be started. Ending the connection gives it
/// up: see [`Client::stopper`].
pub fn create(
    client: &mut Client,
    computer: NewComputer,
    tell: impl FnMut(Progress),
) -> io::Result<()> {
    client.follow(&ClientMessage::NewComputer { computer }, tell)
}

pub fn order(client: &mut Client, name: &str, order: Order) -> io::Result<()> {
    let name = name.to_owned();
    client.done(&ClientMessage::OrderComputer { name, order })
}

/// Starts one. One that turns off is started once it is off, and `waits` is called first. One
/// that is on, or stays on after all, shows its window.
pub fn start(client: &mut Client, name: &str, waits: impl FnOnce()) -> io::Result<()> {
    let mut waits = Some(waits);
    while is_leaving(&client.status()?.computers, name) {
        if let Some(waits) = waits.take() {
            waits();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    show(client, name)
}

/// Shows its window, and starts one that is off. Done once the window is there, or an error that
/// says why there is none.
pub fn show(client: &mut Client, name: &str) -> io::Result<()> {
    order(client, name, Order::Show)?;
    let begun = Instant::now();
    loop {
        if let Some(end) = window(&client.status()?.computers, name, begun.elapsed()) {
            return end.map_err(io::Error::other);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// What became of the window that `name` was asked for so long ago. `None`: nothing yet.
fn window(all: &[Computer], name: &str, waited: Duration) -> Option<Result<(), String>> {
    /// Until then, that it has no window may be of an earlier try.
    const TRIED: Duration = Duration::from_secs(2);
    const LONGEST: Duration = Duration::from_secs(20);
    let Some(one) = all.iter().find(|one| one.name == name) else {
        return Some(Err(format!("{name} was deleted")));
    };
    let Some(now) = one.now else {
        let why = one.error.clone();
        return Some(Err(why.unwrap_or_else(|| format!("{name} is off again"))));
    };
    if now.shown {
        Some(Ok(()))
    } else if now.no_window && waited >= TRIED {
        Some(Err(Trouble::Window.text().to_owned()))
    } else {
        (waited >= LONGEST).then(|| Err(format!("{name} is on, and its window did not come")))
    }
}

/// Whether one was told to turn off, and may. It says itself when it gives that up.
fn is_leaving(all: &[Computer], name: &str) -> bool {
    all.iter()
        .any(|one| one.name == name && one.now.is_some_and(|now| now.leaving))
}

/// Cuts its power, and waits until it is off, so that what comes next finds it so.
pub fn cut(client: &mut Client, name: &str) -> io::Result<()> {
    order(client, name, Order::Cut)?;
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let computers = client.status()?.computers;
        if !computers
            .iter()
            .any(|one| one.name == name && one.now.is_some())
        {
            return Ok(());
        }
        if Instant::now() >= until {
            return Err(io::Error::other(format!("{name} is still on")));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Changes what was chosen for it. It counts from its next start.
pub fn choose(client: &mut Client, name: &str, choices: Choices) -> io::Result<()> {
    let name = name.to_owned();
    client.done(&ClientMessage::SetComputer { name, choices })
}

pub fn delete(client: &mut Client, name: &str) -> io::Result<()> {
    let name = name.to_owned();
    client.done(&ClientMessage::DeleteComputer { name })
}

/// Gives those that run an order after which they should be off, and waits for that. It
/// needs no daemon, which they outlive. Returns those that are still on.
pub fn end(paths: &Paths, order: Order, patience: Duration) -> io::Result<Vec<String>> {
    let entries = match std::fs::read_dir(paths.computers_dir()) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let names = entries.filter_map(|entry| entry.ok()?.file_name().into_string().ok());
    let mut running = Vec::new();
    for name in names {
        match BlockingStream::connect(paths.computer_socket(&name)) {
            Ok(mut stream) => {
                stream.write_all(&encode(&order).map_err(io::Error::other)?)?;
                running.push((name, stream));
            }
            // It is off.
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::NotFound | ErrorKind::ConnectionRefused
                ) => {}
            Err(error) => return Err(error),
        }
    }
    let until = Instant::now() + patience;
    let mut on = Vec::new();
    for (name, stream) in running {
        if !is_off(stream, until)? {
            on.push(name);
        }
    }
    on.sort();
    Ok(on)
}

/// Listens to one until it is gone, or says that it stays on, or it is late.
fn is_off(mut stream: BlockingStream, until: Instant) -> io::Result<bool> {
    let mut decoder = FrameDecoder::new();
    let mut was_leaving = false;
    let mut buffer = [0; 1024];
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(false);
        }
        match stream.set_read_timeout(Some(left)) {
            // macOS says so once the other end is gone: what it said last is still read, and
            // no read waits.
            Err(error) if error.kind() == ErrorKind::InvalidInput => {}
            set => set?,
        }
        match stream.read(&mut buffer) {
            Ok(0) => return Ok(true),
            Ok(read) => decoder.push(&buffer[..read]),
            Err(error) => match error.kind() {
                ErrorKind::ConnectionReset | ErrorKind::BrokenPipe => return Ok(true),
                ErrorKind::WouldBlock | ErrorKind::TimedOut => return Ok(false),
                ErrorKind::Interrupted => {}
                _ => return Err(error),
            },
        }
        while let Some(now) = decoder.next_message::<Now>().map_err(io::Error::other)? {
            // The first is from before the order: it may tell of an earlier one.
            if was_leaving && now.stays_on {
                return Ok(false);
            }
            was_leaving |= now.leaving;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: Now = Now {
        on: true,
        shown: false,
        leaving: false,
        stays_on: false,
        installing: None,
        no_network: false,
        disk_full: false,
        no_window: false,
    };
    const LEAVING: Now = Now {
        leaving: true,
        ..ON
    };
    const STAYS: Now = Now {
        stays_on: true,
        ..ON
    };

    #[test]
    fn a_window_that_comes_and_one_that_does_not() {
        let after = |now: Option<Now>, seconds| {
            let mut computer = Computer {
                name: "work".into(),
                kept: new("work", choices(8)).unwrap().kept,
                now,
                error: None,
            };
            computer.error = now.is_none().then(|| "it broke".into());
            window(&[computer], "work", Duration::from_secs(seconds))
        };
        let shown = Now { shown: true, ..ON };
        let none = Now {
            no_window: true,
            ..ON
        };
        assert_eq!(after(Some(ON), 1), None);
        assert_eq!(after(Some(shown), 1), Some(Ok(())));
        // That may be of the time before.
        assert_eq!(after(Some(none), 1), None);
        let said = Trouble::Window.text().to_owned();
        assert_eq!(after(Some(none), 2), Some(Err(said)));
        assert!(matches!(after(Some(ON), 20), Some(Err(_))));
        assert_eq!(after(None, 1), Some(Err("it broke".into())));
        assert!(matches!(window(&[], "work", Duration::ZERO), Some(Err(_))));
    }

    /// Whether one that says `all`, and then ends or not, is off.
    fn ends(all: &[Now], goes: bool) -> bool {
        let (ours, mut theirs) = BlockingStream::pair().unwrap();
        for now in all {
            theirs.write_all(&encode(now).unwrap()).unwrap();
        }
        let theirs = (!goes).then_some(theirs);
        let off = is_off(ours, Instant::now() + Duration::from_millis(200)).unwrap();
        drop(theirs);
        off
    }

    #[test]
    fn one_is_off_when_its_program_is_gone() {
        assert!(ends(&[ON, LEAVING], true));
        assert!(!ends(&[ON, LEAVING, STAYS], false));
        // It is late.
        assert!(!ends(&[ON, LEAVING], false));
        // It stayed on the last time, and not now.
        assert!(ends(&[STAYS, LEAVING], true));
    }

    #[test]
    fn where_there_are_none_nothing_is_waited_for() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(home.path());
        let patience = Duration::from_secs(60);
        assert!(end(&paths, Order::TurnOff, patience).unwrap().is_empty());
        std::fs::create_dir_all(paths.computer("off")).unwrap();
        assert!(end(&paths, Order::TurnOff, patience).unwrap().is_empty());
    }
}
