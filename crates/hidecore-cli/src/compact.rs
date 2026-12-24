//! `hidecore compact`: gives Windows the space back that hideCore's disk no longer needs
//! (ADR 0033, 8). Only when it is asked to, and once it was said what that stops.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use hidecore_client::control::Client;
use hidecore_client::show::Size;
use hidecore_core::disk::{CopyPlace, DiskUse};
use hidecore_core::protocol::{ClientMessage, ServerMessage};
use hidecore_platform::files;

use crate::machines::Line;

/// Less than this is not worth stopping anything for.
const LITTLE: u64 = 1_000_000_000;
/// Less than this is the same size to who reads it.
const SEEN: u64 = 10_000_000;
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
        println!(
            "About {} could go back, which is not worth stopping hideCore for.",
            Size(disk.spare())
        );
        return Ok(());
    }
    let copy = place(wishes, &disk)?;
    println!("{}", says(&disk, copy.as_ref()));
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
    let copy = copy.map(|copy| copy.folder.to_string_lossy().into_owned());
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
        Some(back) if back >= SEEN => println!(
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

/// Where the copy goes.
#[derive(Debug, PartialEq, Eq)]
struct Place {
    folder: PathBuf,
    /// It is beside the disk, where all that is in it can be read already.
    is_beside: bool,
    /// Whether the drive keeps who may read a file.
    keeps_rights: bool,
}

/// The folder for the copy. `None` without one, by the user's wish or for lack of room.
fn place(wishes: &Wishes, disk: &DiskUse) -> io::Result<Option<Place>> {
    if wishes.no_copy {
        return Ok(None);
    }
    if let Some(folder) = &wishes.copy_to {
        // The daemon has another folder that it is in.
        let folder = std::path::absolute(folder)?;
        let mut beside = disk.places.iter().filter(|place| place.is_beside);
        return Ok(Some(Place {
            is_beside: beside.any(|place| Path::new(&place.folder) == folder),
            keeps_rights: files::keeps_rights(&folder)?,
            folder,
        }));
    }
    let Some(CopyPlace {
        folder, is_beside, ..
    }) = disk.places.first()
    else {
        return Ok(None);
    };
    // Nobody reads there what the copy has in it.
    if wishes.yes && !is_beside {
        return Err(io::Error::other(format!(
            "there is no room for a copy beside the disk, and on another drive it would have all \
             that is in your volumes. If that is right, say so with --copy-to \"{folder}\", or go \
             on without a copy with --no-copy"
        )));
    }
    Ok(Some(Place {
        folder: folder.into(),
        is_beside: *is_beside,
        keeps_rights: true,
    }))
}

/// What happens, before anybody is asked.
fn says(disk: &DiskUse, copy: Option<&Place>) -> String {
    let mut text = format!(
        "About {} can go back to Windows.\n\n\
         Windows is told first what is free, which can take some minutes. hideCore goes on \
         running, and Ctrl+C leaves everything as it is.\n\
         Then hideCore and all that runs in it stop until it is done, also if this window is \
         closed. Afterwards what comes back after a restart does so: containers with a restart \
         policy, and machines that are kept running.\n\
         Do not shut Windows down until it is done.\n",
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
        Some(copy) => format!(
            "Before it is touched, the disk is copied to {}, {}, which takes most of the time. \
             The copy is deleted if all went well, once hideCore runs again and has the names of all \
             that it had.{}",
            copy.folder.display(),
            Size(disk.takes),
            copy.risk()
        ),
        None => format!(
            "There is NO COPY of the disk, which would need {}: if Windows damaged it on the \
             way, your images, volumes and machines would be lost.",
            Size(disk.takes)
        ),
    };
    text
}

impl Place {
    /// What a copy there means for what is in it.
    fn risk(&self) -> String {
        if self.is_beside {
            return String::new();
        }
        let who = if self.keeps_rights {
            "Only you can open it on this computer, but the drive may not be encrypted: whoever \
             has the drive could read it."
        } else {
            "That drive does not keep who may open a file: everybody who uses this computer, or \
             has the drive, can read it."
        };
        format!(
            "\n\nThat is another drive, and the copy has all that is in your volumes, passwords \
             and databases too. {who}"
        )
    }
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
                    is_beside: *folder == "beside",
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
        let copy = |is_beside, keeps_rights| Place {
            folder: "there".into(),
            is_beside,
            keeps_rights,
        };
        let text = says(&disk(&[], &["Ubuntu", "Debian"]), Some(&copy(true, true)));
        assert!(text.contains("About 21.0 GB"), "{text}");
        assert!(
            text.contains("New terminals of Ubuntu, Debian wait"),
            "{text}"
        );
        assert!(text.contains("copied to there, 71.0 GB"), "{text}");
        assert!(!text.contains("another drive"), "{text}");
        for (keeps_rights, who) in [
            (true, "may not be encrypted"),
            (false, "everybody who uses"),
        ] {
            let text = says(&disk(&[], &[]), Some(&copy(false, keeps_rights)));
            assert!(
                text.contains("all that is in your volumes") && text.contains(who),
                "{text}"
            );
        }
        let text = says(&disk(&[], &[]), None);
        assert!(!text.contains("terminals"), "{text}");
        assert!(text.contains("NO COPY"), "{text}");
    }

    #[test]
    fn where_the_copy_goes() {
        let two = disk(&["beside", "second"], &[]);
        let first = place(&wishes(), &two).unwrap().unwrap();
        assert!(first.is_beside && first.folder == Path::new("beside"));
        // To another drive only where that was read, or named.
        let far = disk(&["second"], &[]);
        assert!(!place(&wishes(), &far).unwrap().unwrap().is_beside);
        let yes = || Wishes {
            yes: true,
            ..wishes()
        };
        assert_eq!(place(&yes(), &two).unwrap(), Some(first));
        let why = place(&yes(), &far).unwrap_err().to_string();
        assert!(why.contains("--copy-to \"second\""), "{why}");
        assert_eq!(place(&yes(), &disk(&[], &[])).unwrap(), None);
        assert_eq!(place(&wishes(), &disk(&[], &[])).unwrap(), None);
        let none = Wishes {
            no_copy: true,
            ..wishes()
        };
        assert_eq!(place(&none, &two).unwrap(), None);
        let own = Wishes {
            copy_to: Some("own".into()),
            ..yes()
        };
        let own = place(&own, &two).unwrap().unwrap();
        assert!(own.folder.is_absolute() && own.folder.ends_with("own") && !own.is_beside);
    }
}
