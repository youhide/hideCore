//! `hidecore compact`: gives Windows the space back that hideCore's disk no longer needs
//! (ADR 0033, 8). Only when it is asked to, and once it was said what that stops.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use hidecore_client::control::Client;
use hidecore_client::show::Size;
use hidecore_core::disk::{CopyPlace, DiskUse};
use hidecore_core::protocol::{ClientMessage, ServerMessage};

use crate::machines::Line;

/// Less than this is not worth stopping anything for.
const LITTLE: u64 = 100_000_000;
/// What the user types to go on, and to go on without a copy.
const YES: &str = "compact";
const WITHOUT: &str = "without a copy";

pub struct Wishes {
    pub yes: bool,
    pub copy_to: Option<PathBuf>,
    pub no_copy: bool,
}

pub fn run(client: &mut Client, wishes: &Wishes) -> io::Result<()> {
    let ServerMessage::Disk(disk) = client.ask(&ClientMessage::Disk)? else {
        return Err(io::Error::other("the daemon answered something else"));
    };
    println!(
        "hideCore's disk takes {} of this computer and has {} in it.",
        Size(disk.takes),
        Size(disk.holds)
    );
    if disk.spare() < LITTLE {
        println!("There is nothing to give back.");
        return Ok(());
    }
    let copy = place(wishes, &disk)?;
    println!("{}", says(&disk, copy.as_deref()));
    if !wishes.yes && !agrees(copy.is_some() || wishes.no_copy)? {
        println!("Nothing was changed.");
        return Ok(());
    }
    // Without a question nobody has seen that there is none.
    if wishes.yes && copy.is_none() && !wishes.no_copy {
        return Err(io::Error::other(
            "no drive has room for a copy of the disk: name a folder with --copy-to, or go on \
             without one with --no-copy",
        ));
    }
    let copy = copy.map(|copy| copy.to_string_lossy().into_owned());
    let mut line = Line::default();
    let mut answer = client.ask(&ClientMessage::Compact { copy });
    let done = loop {
        match answer {
            Ok(ServerMessage::Progress { progress }) => line.show(&progress),
            Ok(ServerMessage::Compacted(done)) => break Ok(done),
            Ok(_) => break Err(io::Error::other("the daemon answered something else")),
            Err(error) => break Err(error),
        }
        answer = client.next_message();
    };
    line.end();
    let done = done?;
    match done.before.checked_sub(done.after) {
        Some(back) if back >= LITTLE => println!(
            "Windows has {} back: the disk takes {} now.",
            Size(back),
            Size(done.after)
        ),
        _ => println!(
            "Nothing came back: the disk still takes {}. What is free in it may be between what \
             is not.",
            Size(done.after)
        ),
    }
    Ok(())
}

/// The folder for the copy. `None` without one, by the user's wish or for lack of room.
fn place(wishes: &Wishes, disk: &DiskUse) -> io::Result<Option<PathBuf>> {
    if wishes.no_copy {
        return Ok(None);
    }
    match &wishes.copy_to {
        // The daemon has another folder that it is in.
        Some(folder) => std::path::absolute(folder).map(Some),
        None => Ok(disk
            .places
            .first()
            .map(|CopyPlace { folder, .. }| PathBuf::from(folder))),
    }
}

/// What happens, before anybody is asked.
fn says(disk: &DiskUse, copy: Option<&Path>) -> String {
    let mut text = format!(
        "About {} can go back to Windows.\n\n\
         Windows is told first what is free, which can take some minutes. hideCore goes on \
         running, and Ctrl+C leaves everything as it is.\n\
         Then hideCore and all that runs in it stop until it is done, also if this window is \
         closed. Afterwards what comes back after a restart does so: containers with a restart \
         policy, and machines that are kept running.\n",
        Size(disk.spare())
    );
    match &disk.others[..] {
        [] => {}
        others => {
            text += &format!(
                "New terminals of {} wait for some seconds meanwhile. What runs there goes on.\n",
                others.join(", ")
            )
        }
    }
    text += &match copy {
        Some(folder) => format!(
            "Before it is touched, the disk is copied to {}, {}, which takes most of the time. \
             The copy is deleted once hideCore runs again and has all that it had.",
            folder.display(),
            Size(disk.takes)
        ),
        None => format!(
            "There is NO COPY of the disk, which would need {}: if Windows damaged it on the \
             way, your images, volumes and machines would be lost.",
            Size(disk.takes)
        ),
    };
    text
}

/// `is_plain` where the user knows what they get: otherwise more than a word is to be typed.
fn agrees(is_plain: bool) -> io::Result<bool> {
    let word = if is_plain { YES } else { WITHOUT };
    print!("\nType `{word}` to go on, or press Enter to leave it: ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(answer.trim() == word)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(places: &[&str], others: &[&str]) -> DiskUse {
        DiskUse {
            file: r"C:\d\ext4.vhdx".into(),
            takes: 71_000_000_000,
            holds: 50_000_000_000,
            places: places
                .iter()
                .map(|folder| CopyPlace {
                    folder: (*folder).into(),
                    free: 1,
                })
                .collect(),
            others: others.iter().map(|&name| name.into()).collect(),
        }
    }

    fn wishes() -> Wishes {
        Wishes {
            yes: false,
            copy_to: None,
            no_copy: false,
        }
    }

    #[test]
    fn it_is_said_what_happens() {
        let text = says(&disk(&[], &["Ubuntu", "Debian"]), Some(Path::new("there")));
        assert!(text.contains("About 21.0 GB"), "{text}");
        assert!(
            text.contains("New terminals of Ubuntu, Debian wait"),
            "{text}"
        );
        assert!(text.contains("copied to there, 71.0 GB"), "{text}");
        let text = says(&disk(&[], &[]), None);
        assert!(!text.contains("terminals"), "{text}");
        assert!(text.contains("NO COPY"), "{text}");
    }

    #[test]
    fn where_the_copy_goes() {
        let two = disk(&["first", "second"], &[]);
        let first = place(&wishes(), &two).unwrap();
        assert_eq!(first.as_deref(), Some(Path::new("first")));
        assert_eq!(place(&wishes(), &disk(&[], &[])).unwrap(), None);
        let none = Wishes {
            no_copy: true,
            ..wishes()
        };
        assert_eq!(place(&none, &two).unwrap(), None);
        let own = Wishes {
            copy_to: Some("own".into()),
            ..wishes()
        };
        let own = place(&own, &two).unwrap().unwrap();
        assert!(own.is_absolute() && own.ends_with("own"));
    }
}
