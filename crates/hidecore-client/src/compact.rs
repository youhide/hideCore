//! Giving Windows the space back that hideCore's disk no longer needs (ADR 0033, 8), as the
//! command line and the app ask for it, and the words that both say it with.

use std::io;
use std::path::{Path, PathBuf};

use hidecore_core::disk::{Compacted, CopyPlace, DiskUse};
use hidecore_core::machine::Progress;
use hidecore_core::protocol::{ClientMessage, ServerMessage};
use hidecore_platform::files;

use crate::control::Client;
use crate::show::Size;

/// Less than this is not worth stopping anything for.
const LITTLE: u64 = 1_000_000_000;
/// Less than this is the same size to who reads it.
const SEEN: u64 = 10_000_000;

/// Where nobody can say any more what came of it.
const LOST: &str = "hideCore ended before this was done. Once it runs again, look at its disk \
                    again: if a copy of it was left, you hear where it is";

fn unexpected() -> io::Error {
    io::Error::other("the daemon answered something else")
}

/// What the disk takes and holds. It wakes the engine.
pub fn disk(client: &mut Client) -> io::Result<DiskUse> {
    match client.ask(&ClientMessage::Disk)? {
        ServerMessage::Disk(disk) => Ok(disk),
        _ => Err(unexpected()),
    }
}

/// Gives the space back, with a copy of the disk in the folder `copy` first. `on` hears how it
/// goes.
pub fn run(
    client: &mut Client,
    copy: Option<&Path>,
    mut on: impl FnMut(Progress),
) -> io::Result<Compacted> {
    let copy = copy.map(|copy| copy.to_string_lossy().into_owned());
    let mut answer = client.ask(&ClientMessage::Compact { copy });
    loop {
        match answer {
            Ok(ServerMessage::Progress { progress }) => on(progress),
            Ok(ServerMessage::Compacted(done)) => return Ok(done),
            Ok(_) => return Err(unexpected()),
            Err(error) if is_gone(&error) => return Err(io::Error::other(LOST)),
            Err(error) => return Err(error),
        }
        answer = client.next_message();
    }
}

/// Whether the daemon went away, and did not say why.
fn is_gone(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe
    )
}

/// Where the copy goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub folder: PathBuf,
    /// It is beside the disk, where all that is in it can be read already.
    pub is_beside: bool,
    /// Whether the drive keeps who may read a file.
    pub keeps_rights: bool,
}

impl Place {
    /// The best one that has the room. `None` where no drive does.
    pub fn best(disk: &DiskUse) -> Option<Self> {
        let CopyPlace {
            folder, is_beside, ..
        } = disk.places.first()?;
        Some(Self {
            folder: folder.into(),
            is_beside: *is_beside,
            // No other is offered.
            keeps_rights: true,
        })
    }

    /// The one that the user names.
    pub fn named(disk: &DiskUse, folder: &Path) -> io::Result<Self> {
        // The daemon has another folder that it is in.
        let folder = std::path::absolute(folder)?;
        let mut beside = disk.places.iter().filter(|place| place.is_beside);
        Ok(Self {
            is_beside: beside.any(|place| Path::new(&place.folder) == folder),
            keeps_rights: files::keeps_rights(&folder)?,
            folder,
        })
    }

    /// What a copy there means for what is in it.
    fn risk(&self) -> Option<String> {
        if self.is_beside {
            return None;
        }
        let who = if self.keeps_rights {
            "Only you can open it on this computer, but the drive may not be encrypted: whoever \
             has the drive could read it."
        } else {
            "That drive does not keep who may open a file: everybody who uses this computer, or \
             has the drive, can read it."
        };
        Some(format!(
            "That is another drive, and the copy has all that is in your volumes, passwords and \
             databases too. {who}"
        ))
    }
}

/// The disk as it is.
pub fn takes(disk: &DiskUse) -> String {
    format!(
        "hideCore's disk takes {} of this computer and has {} in it.",
        Size(disk.takes),
        Size(disk.holds)
    )
}

/// What of it can go back.
pub fn spare(disk: &DiskUse) -> String {
    format!("About {} can go back to Windows.", Size(disk.spare()))
}

/// Why nothing is to be done, where that is so.
pub fn too_little(disk: &DiskUse) -> Option<String> {
    (disk.spare() < LITTLE).then(|| {
        format!(
            "About {} could go back, which is not worth stopping hideCore for.",
            Size(disk.spare())
        )
    })
}

/// What happens, before anybody is asked. `leave` is what the user does to end it while that can
/// be done.
pub fn what_happens(disk: &DiskUse, leave: &str) -> Vec<String> {
    let mut all = vec![
        format!(
            "Windows is told first what is free, which can take some minutes. hideCore goes on \
             running, and {leave} leaves everything as it is."
        ),
        "Then hideCore and all that runs in it stop until it is done, also if this window is \
         closed. Afterwards what comes back after a restart does so: containers with a restart \
         policy, and machines that are kept running."
            .to_owned(),
        "Do not shut Windows down until it is done.".to_owned(),
    ];
    if !disk.others.is_empty() {
        all.push(format!(
            "New terminals of {} wait for some seconds meanwhile. What runs there goes on.",
            disk.others.join(", ")
        ));
    }
    all
}

/// What becomes of the copy and who can read it, or what it means that there is none.
pub fn about_copy(disk: &DiskUse, copy: Option<&Place>) -> Vec<String> {
    let Some(copy) = copy else {
        return vec![format!(
            "There is NO COPY of the disk, which would need {}: if Windows damaged it on the \
             way, your images, volumes and machines would be lost.",
            Size(disk.takes)
        )];
    };
    let mut all = vec![format!(
        "Before it is touched, the disk is copied to {}, {}, which takes most of the time. The \
         copy is deleted if all went well, once hideCore runs again and has the names of all that \
         it had.",
        copy.folder.display(),
        Size(disk.takes)
    )];
    all.extend(copy.risk());
    all
}

/// What came of it.
pub fn came_back(done: &Compacted) -> String {
    match done.before.checked_sub(done.after) {
        Some(back) if back >= SEEN => format!(
            "Windows has {} back: the disk takes {} now.",
            Size(back),
            Size(done.after)
        ),
        _ => format!(
            "Nothing came back: the disk still takes {}. What is free in it may be between what \
             is not.",
            Size(done.after)
        ),
    }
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

    #[test]
    fn it_is_said_what_happens() {
        let two = disk(&[], &["Ubuntu", "Debian"]);
        assert_eq!(spare(&two), "About 19.9 GB can go back to Windows.");
        let text = what_happens(&two, "Ctrl+C").join("\n");
        assert!(text.contains("and Ctrl+C leaves"), "{text}");
        assert!(
            text.contains("New terminals of Ubuntu, Debian wait"),
            "{text}"
        );
        let text = what_happens(&disk(&[], &[]), "Cancel").join("\n");
        assert!(!text.contains("terminals"), "{text}");
    }

    #[test]
    fn it_is_said_what_becomes_of_the_copy() {
        let copy = |is_beside, keeps_rights| Place {
            folder: "there".into(),
            is_beside,
            keeps_rights,
        };
        let about = |copy: Option<Place>| about_copy(&disk(&[], &[]), copy.as_ref()).join("\n");
        let text = about(Some(copy(true, true)));
        assert!(text.contains("copied to there, 71.0 GB"), "{text}");
        assert!(!text.contains("another drive"), "{text}");
        for (keeps_rights, who) in [
            (true, "may not be encrypted"),
            (false, "everybody who uses"),
        ] {
            let text = about(Some(copy(false, keeps_rights)));
            assert!(
                text.contains("all that is in your volumes") && text.contains(who),
                "{text}"
            );
        }
        assert!(about(None).contains("NO COPY"));
    }

    #[test]
    fn where_the_copy_goes() {
        let two = disk(&["beside", "second"], &[]);
        let best = Place::best(&two).unwrap();
        assert!(best.is_beside && best.folder == Path::new("beside"));
        assert!(!Place::best(&disk(&["second"], &[])).unwrap().is_beside);
        assert_eq!(Place::best(&disk(&[], &[])), None);
        let own = Place::named(&two, Path::new("src")).unwrap();
        assert!(own.folder.is_absolute() && own.folder.ends_with("src") && !own.is_beside);
    }

    #[test]
    fn little_is_left_alone() {
        let mut one = disk(&[], &[]);
        assert_eq!(too_little(&one), None);
        one.holds = one.takes - LITTLE + 1;
        assert!(too_little(&one).unwrap().contains("not worth stopping"));
        // The disk may hold more than its file takes.
        one.holds = one.takes + 1;
        assert!(too_little(&one).is_some());
    }

    #[test]
    fn what_came_of_it() {
        let done = |before, after| came_back(&Compacted { before, after });
        assert_eq!(
            done(71_000_000_000, 50_000_000_000),
            "Windows has 21.0 GB back: the disk takes 50.0 GB now."
        );
        for after in [71_000_000_000 - SEEN + 1, 72_000_000_000] {
            assert!(done(71_000_000_000, after).starts_with("Nothing came back"));
        }
    }
}
