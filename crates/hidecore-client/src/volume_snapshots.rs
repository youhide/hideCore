//! Snapshots of Docker's volumes (ADR 0051), as the app and the command line ask for them, and
//! what both say about it.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use hidecore_core::machine::Progress;
use hidecore_core::protocol::{ClientMessage, ServerMessage};
use hidecore_core::volumes::{
    KeptVolume, OfVolume, PROJECT, SnapshotJob, User, VolumeNow, VolumeSnapshot,
};

use crate::control::{Client, unexpected};
use crate::machines::{follow_at_work, is_new};
use crate::show::{Size, moment};
use crate::work::Worker;

/// What the sizes of snapshots say.
pub const SIZES: &str = "Each size is what its files add up to. Where the disk can share them \
                         with the volume's, it takes less.";

/// What a snapshot of a volume is not.
pub const NO_BACKUP: &str = "A snapshot is on the same disk as the volume: it is no backup.";

/// What the files are like that were taken while a container was paused.
pub const AS_IF_THE_POWER_HAD_GONE: &str =
    "In the copy it is as if the power had gone just then, which a database can start from.";

/// Does something that takes a while with a volume, and tells how it goes. Ending the
/// connection gives it up: see [`Client::stopper`].
pub fn work(client: &mut Client, job: SnapshotJob, tell: impl FnMut(Progress)) -> io::Result<()> {
    is_new(client)?;
    client.follow(&ClientMessage::SnapshotJob { job }, tell)
}

/// [`work`] for a [`Worker`], whose stop gives it up: the volume and its containers are then as
/// they were.
pub fn at_work(control: &Path, job: SnapshotJob, worker: &Worker) -> io::Result<()> {
    follow_at_work(control, &ClientMessage::SnapshotJob { job }, worker)
}

/// The volumes that have snapshots, also those that are gone. Starts the engine.
pub fn kept(client: &mut Client) -> io::Result<Vec<KeptVolume>> {
    is_new(client)?;
    match client.ask(&ClientMessage::KeptVolumes)? {
        ServerMessage::KeptVolumes { volumes } => Ok(volumes),
        _ => Err(unexpected()),
    }
}

/// What the files of each volume take on the disk, in bytes, by name. Starts the engine.
pub fn sizes(client: &mut Client) -> io::Result<BTreeMap<String, u64>> {
    is_new(client)?;
    match client.ask(&ClientMessage::VolumeSizes)? {
        ServerMessage::VolumeSizes { sizes } => Ok(sizes),
        _ => Err(unexpected()),
    }
}

/// A volume as it is now, with who has it and its snapshots. Starts the engine.
pub fn now(client: &mut Client, volume: &str) -> io::Result<VolumeNow> {
    is_new(client)?;
    let volume = volume.to_owned();
    match client.ask(&ClientMessage::VolumeNow { volume })? {
        ServerMessage::VolumeNow(now) => Ok(*now),
        _ => Err(unexpected()),
    }
}

/// Deletes a snapshot of a volume.
pub fn forget(client: &mut Client, volume: &str, snapshot: &str) -> io::Result<()> {
    is_new(client)?;
    let (volume, snapshot) = (volume.to_owned(), snapshot.to_owned());
    client.done(&ClientMessage::ForgetVolumeSnapshot { volume, snapshot })
}

/// [`forget`] for several, one after the other.
pub fn forget_all(client: &mut Client, volume: &str, snapshots: &[String]) -> io::Result<()> {
    let mut all = snapshots.iter();
    all.try_for_each(|snapshot| forget(client, volume, snapshot))
}

/// `a`, `a and b`, or `a, b and c`.
pub fn names<'a>(all: impl IntoIterator<Item = &'a str>) -> String {
    let all: Vec<_> = all.into_iter().collect();
    match all.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_owned(),
        Some((last, others)) => format!("{} and {last}", others.join(", ")),
    }
}

/// The names of some of the containers that have a volume.
pub fn of_those(now: &VolumeNow, which: impl Fn(&User) -> bool) -> Vec<&str> {
    let which = now.containers.iter().filter(|one| which(one));
    which.map(|one| &*one.runs.container).collect()
}

/// What a copy of a volume as it is takes, and what there is.
pub fn takes(volume: &str, now: &VolumeNow) -> String {
    let room = Size(now.room);
    if now.clones {
        return format!("This takes little now, and grows as {volume} changes. {room} are free.");
    }
    format!("This takes {}. {room} are free.", Size(now.size))
}

/// The other volumes that whoever writes to this one can write to: a database that is in both is
/// only half in the copy.
pub fn also(now: &VolumeNow) -> Vec<String> {
    let writers = now.containers.iter();
    let writers = writers.filter(|one| one.writes && !one.also.is_empty());
    let also = writers.map(|one| {
        let others = names(one.also.iter().map(String::as_str));
        let are = if one.also.len() == 1 { "is" } else { "are" };
        let name = &one.runs.container;
        format!("{name} also writes to {others}, which {are} not in this copy.")
    });
    also.collect()
}

/// What going back to a snapshot of a volume that is there loses.
pub fn lost_since(volume: &str, now: &VolumeNow, then: u64) -> String {
    let stops = stops(of_those(now, |one| one.is_up));
    let said = stops.map(|said| format!("{said} ")).unwrap_or_default();
    format!(
        "{said}Everything that changed in {volume} since {} is gone.",
        moment(then)
    )
}

/// That these containers stop, if there are any.
pub fn stops(containers: Vec<&str>) -> Option<String> {
    let (stop, start) = match containers.len() {
        0 => return None,
        1 => ("stops", "starts"),
        _ => ("stop", "start"),
    };
    Some(format!(
        "{} {stop} for this, and {start} again.",
        names(containers)
    ))
}

/// That these stand still, if there are any.
pub fn stand_still(containers: Vec<&str>) -> Option<String> {
    let stand = match containers.len() {
        0 => return None,
        1 => "stands",
        _ => "stand",
    };
    Some(format!(
        "{} {stand} still meanwhile. {AS_IF_THE_POWER_HAD_GONE}",
        names(containers)
    ))
}

/// What is not as it was when a snapshot was taken, and what the user should know of before
/// going back to it.
pub fn different(volume: &str, snapshot: &VolumeSnapshot, now: &VolumeNow) -> Vec<String> {
    let mut said = Vec::new();
    let of = &snapshot.of;
    let project = |labels: &std::collections::HashMap<String, String>| labels.get(PROJECT).cloned();
    if let Some(made) = now.made {
        let (then, today) = (project(&of.labels), project(&now.labels));
        if then != today {
            let of_project = |name: Option<String>| {
                name.map_or("no project".to_owned(), |name| {
                    format!("the project {name}")
                })
            };
            said.push(format!(
                "The snapshot is of a volume of {}, and {volume} is of {} now.",
                of_project(then),
                of_project(today)
            ));
        }
        if made != of.made {
            said.push(format!(
                "It is of an earlier {volume}, made at {}. The one that is there now was made at {}.",
                moment(of.made),
                moment(made)
            ));
        }
    }
    for then in &of.containers {
        let same = |one: &&User| one.runs.container == then.container;
        if let Some(today) = now.containers.iter().find(same)
            && today.runs.image_id != then.image_id
        {
            let name = &then.container;
            said.push(if today.runs.image == then.image {
                format!("{name} runs another version of {} than then.", then.image)
            } else {
                let (then, today) = (&then.image, &today.runs.image);
                format!("{name} ran {then} then, and runs {today} now.")
            });
        }
    }
    said.extend(incomplete(of));
    said
}

/// What a snapshot does not have.
pub fn incomplete(of: &OfVolume) -> Option<String> {
    let missing = of.without_devices;
    (missing > 0).then(|| match missing {
        1 => "A device file is missing in it: the system did not let hideCore make it.".to_owned(),
        _ => format!(
            "{missing} device files are missing in it: the system did not let hideCore make them."
        ),
    })
}

#[cfg(test)]
mod tests {
    use hidecore_core::machine::Snapshot;
    use hidecore_core::volumes::Program;

    use super::*;

    fn runs(container: &str, image: &str) -> Program {
        Program {
            container: container.into(),
            image: image.into(),
            image_id: format!("sha256:{image}"),
        }
    }

    fn a_volume() -> (VolumeNow, VolumeSnapshot) {
        let labels: std::collections::HashMap<_, _> =
            [(PROJECT.to_owned(), "shop".to_owned())].into();
        let has = |name: &str, image: &str, is_up, also: &[&str]| User {
            runs: runs(name, image),
            is_up,
            writes: is_up,
            goes: false,
            also: also.iter().map(|one| (*one).to_owned()).collect(),
        };
        let now = VolumeNow {
            made: Some(1_767_000_000),
            refused: None,
            labels: labels.clone(),
            clones: false,
            size: 640_000_000,
            room: 41_000_000_000,
            containers: vec![
                has("db", "postgres:18", true, &["journal"]),
                has("web", "web", true, &[]),
                has("job", "job", false, &["journal", "other"]),
            ],
            snapshots: Vec::new(),
        };
        let snapshot = VolumeSnapshot {
            snapshot: Snapshot {
                name: "then".into(),
                at: 1_767_000_100,
                size: 1,
            },
            of: OfVolume {
                made: 1_767_000_000,
                labels,
                containers: vec![runs("db", "postgres:18"), runs("gone", "x")],
                without_devices: 0,
            },
        };
        (now, snapshot)
    }

    #[test]
    fn what_is_said_before_a_copy() {
        let (mut now, _) = a_volume();
        assert_eq!(takes("data", &now), "This takes 640 MB. 41.0 GB are free.");
        assert_eq!(
            also(&now),
            ["db also writes to journal, which is not in this copy."]
        );
        now.clones = true;
        assert!(takes("data", &now).starts_with("This takes little now, and grows as data"));
        now.containers[0].also.push("old".into());
        assert_eq!(
            also(&now),
            ["db also writes to journal and old, which are not in this copy."]
        );
    }

    #[test]
    fn what_is_said_before_going_back() {
        let (mut now, mut snapshot) = a_volume();
        let said = lost_since("data", &now, 0);
        assert!(said.starts_with("db and web stop for this, and start again. Everything"));
        assert!(different("data", &snapshot, &now).is_empty());
        now.containers.remove(1);
        assert!(lost_since("data", &now, 0).starts_with("db stops for this, and starts again."));
        now.containers.clear();
        assert!(lost_since("data", &now, 0).starts_with("Everything that changed in data since"));

        let (mut now, _) = a_volume();
        snapshot.of.containers[0] = runs("db", "postgres:17");
        assert_eq!(
            different("data", &snapshot, &now),
            ["db ran postgres:17 then, and runs postgres:18 now."]
        );
        snapshot.of.containers.clear();
        snapshot.of.without_devices = 2;
        now.labels.clear();
        now.made = Some(1);
        let said = different("data", &snapshot, &now);
        assert_eq!(
            said[0],
            "The snapshot is of a volume of the project shop, and data is of no project now."
        );
        assert!(said[1].starts_with("It is of an earlier data, made at "));
        assert!(said[2].starts_with("2 device files are missing"));
        // One that is gone is made anew, as it was.
        now.made = None;
        assert_eq!(different("data", &snapshot, &now).len(), 1);
    }
}
