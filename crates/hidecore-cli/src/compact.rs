//! `hidecore compact`: gives Windows the space back that hideCore's disk no longer needs
//! (ADR 0033, 8). Only when it is asked to, and once it was said what that stops.

use std::io::{self, Write};
use std::path::PathBuf;

use hidecore_client::compact::{self, Place};
use hidecore_client::control::Client;
use hidecore_core::disk::DiskUse;

use crate::machines::Line;

/// What the user types to go on, and to go on without a copy.
const YES: &str = "compact";
const WITHOUT: &str = "without a copy";

pub struct Wishes {
    pub yes: bool,
    pub copy_to: Option<PathBuf>,
    pub no_copy: bool,
}

pub fn run(client: &mut Client, wishes: &Wishes) -> io::Result<()> {
    let disk = compact::disk(client)?;
    println!("{}", compact::takes(&disk));
    if let Some(little) = compact::too_little(&disk) {
        println!("{little}");
        return Ok(());
    }
    let copy = place(wishes, &disk)?;
    println!("{}\n", compact::spare(&disk));
    println!("{}\n", compact::what_happens(&disk, "Ctrl+C").join("\n"));
    println!("{}", compact::about_copy(&disk, copy.as_ref()).join("\n\n"));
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
    let mut line = Line::default();
    let folder = copy.as_ref().map(|copy| copy.folder.as_path());
    let done = compact::run(client, folder, |progress| line.show(&progress));
    line.end();
    println!("{}", compact::came_back(&done?));
    Ok(())
}

/// The folder for the copy. `None` without one, by the user's wish or for lack of room.
fn place(wishes: &Wishes, disk: &DiskUse) -> io::Result<Option<Place>> {
    if wishes.no_copy {
        return Ok(None);
    }
    if let Some(folder) = &wishes.copy_to {
        return Place::named(disk, folder).map(Some);
    }
    let best = Place::best(disk);
    // Nobody reads there what the copy has in it.
    if let Some(place) = best.as_ref().filter(|place| wishes.yes && !place.is_beside) {
        return Err(io::Error::other(format!(
            "there is no room for a copy beside the disk, and on another drive it would have all \
             that is in your volumes. If that is right, say so with --copy-to \"{}\", or go on \
             without a copy with --no-copy",
            place.folder.display()
        )));
    }
    Ok(best)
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
    use std::path::Path;

    use hidecore_core::disk::CopyPlace;

    use super::*;

    fn disk(places: &[&str]) -> DiskUse {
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
            others: Vec::new(),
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
    fn where_the_copy_goes() {
        let two = disk(&["beside", "second"]);
        let first = place(&wishes(), &two).unwrap().unwrap();
        assert!(first.is_beside && first.folder == Path::new("beside"));
        // To another drive only where that was read, or named.
        let far = disk(&["second"]);
        assert!(!place(&wishes(), &far).unwrap().unwrap().is_beside);
        let yes = || Wishes {
            yes: true,
            ..wishes()
        };
        assert_eq!(place(&yes(), &two).unwrap(), Some(first));
        let why = place(&yes(), &far).unwrap_err().to_string();
        assert!(why.contains("--copy-to \"second\""), "{why}");
        assert_eq!(place(&yes(), &disk(&[])).unwrap(), None);
        assert_eq!(place(&wishes(), &disk(&[])).unwrap(), None);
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
