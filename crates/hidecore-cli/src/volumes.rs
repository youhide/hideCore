//! `hidecore volume`: snapshots of Docker's volumes (ADR 0051). All else about them is
//! `docker volume`'s.

use std::io::{self, IsTerminal};

use clap::Subcommand;
use hidecore_client::control::Client;
use hidecore_client::volume_snapshots::{self as snapshots, names};
use hidecore_client::{machines, show};
use hidecore_core::machine::{Snapshot, check_snapshot_name};
use hidecore_core::paths::Paths;
use hidecore_core::volumes::{
    Quiet, SnapshotJob, TOO_LONG, VolumeNow, VolumeSnapshot, is_over_in_time, is_short,
};

use crate::machines::{Line, agrees};

#[derive(Subcommand)]
pub enum VolumeCommand {
    /// Keeps a volume's files as they are, to go back to later. Before a migration, for
    /// example. It is no backup: it is on the same disk. It stays when the volume is deleted.
    Snapshot {
        volume: String,
        /// What to call it. Without it, the date and the time.
        snapshot: Option<String>,
        #[command(flatten)]
        quiet: QuietArgs,
    },
    /// The snapshots of a volume, or of all, also of those that are deleted.
    Snapshots { volume: Option<String> },
    /// Has a volume's files be as they were in a snapshot. What changed since is lost. The
    /// containers that have it stop for that, and start again. A volume that is deleted is
    /// made again.
    Back {
        volume: String,
        snapshot: String,
        /// Keep it as it is now, too, as one more snapshot.
        #[arg(long)]
        keep: bool,
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },
    /// Makes a second volume with the files of one.
    Copy {
        volume: String,
        /// The name of the second one.
        second: String,
        /// Of this snapshot, and not of the volume as it is.
        #[arg(long, value_name = "SNAPSHOT", conflicts_with_all = ["stop", "pause"])]
        from: Option<String>,
        #[command(flatten)]
        quiet: QuietArgs,
    },
    /// Deletes a snapshot of a volume.
    Forget {
        volume: String,
        snapshot: String,
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(clap::Args)]
pub struct QuietArgs {
    /// Stop the containers that write to it, and start them again, whatever its size.
    #[arg(long)]
    stop: bool,
    /// Pause them without asking, for 30 seconds at most. A small volume needs neither.
    #[arg(long, conflicts_with = "stop")]
    pause: bool,
}

pub fn run(command: VolumeCommand, paths: &Paths) -> io::Result<()> {
    let mut client = connect(paths)?;
    match command {
        VolumeCommand::Snapshot {
            volume,
            snapshot,
            quiet,
        } => {
            let now = that_is_there(&mut client, &volume)?;
            let snapshot = snapshot.unwrap_or_else(|| free_name(&now));
            check_snapshot_name(&snapshot).map_err(io::Error::other)?;
            if (now.snapshots.iter()).any(|one| one.snapshot.name == snapshot) {
                let taken = format!("{volume} has a snapshot called {snapshot} already");
                return Err(io::Error::other(taken));
            }
            let Some(quiet) = may_be_quiet(&volume, &now, &quiet)? else {
                println!("No snapshot was taken.");
                return Ok(());
            };
            let job = SnapshotJob::Take {
                volume: volume.clone(),
                snapshot: snapshot.clone(),
                quiet,
            };
            work(&mut client, job)?;
            println!("{volume} has the snapshot {snapshot}.");
            // The connection was for that work.
            let now = snapshots::now(&mut connect(paths)?, &volume)?;
            if let Some(missing) = snapshots::incomplete(&find(&now, &volume, &snapshot)?.of) {
                println!("{missing}");
            }
        }
        VolumeCommand::Snapshots { volume } => list(&mut client, volume)?,
        VolumeCommand::Back {
            volume,
            snapshot,
            keep,
            yes,
        } => {
            let now = snapshots::now(&mut client, &volume)?;
            let found = find(&now, &volume, &snapshot)?;
            let then = found.snapshot.at;
            let keep = (keep && now.made.is_some()).then(|| free_name(&now));
            let different = snapshots::different(&volume, found, &now);
            for one in &different {
                println!("{one}");
            }
            let loses = now.made.is_some() && keep.is_none();
            if !yes && (loses || !different.is_empty()) {
                if now.made.is_some() {
                    println!("{}", snapshots::lost_since(&volume, &now, then));
                }
                if !agrees("Go back?")? {
                    println!("Nothing changed. With --keep it is kept as it is now, too.");
                    return Ok(());
                }
            }
            let job = SnapshotJob::Back {
                volume: volume.clone(),
                snapshot,
                keep: keep.clone(),
            };
            work(&mut client, job)?;
            println!("{volume} is as it was at {}.", show::moment(then));
            if let Some(keep) = keep {
                println!("As it was until now, it is in the snapshot {keep}.");
            }
        }
        VolumeCommand::Copy {
            volume,
            second,
            from,
            quiet,
        } => {
            let quiet = if let Some(from) = &from {
                // Nothing is at work with a snapshot.
                let now = snapshots::now(&mut client, &volume)?;
                find(&now, &volume, from)?;
                Quiet::Short
            } else {
                let now = that_is_there(&mut client, &volume)?;
                match may_be_quiet(&volume, &now, &quiet)? {
                    Some(quiet) => quiet,
                    None => {
                        println!("No volume was made.");
                        return Ok(());
                    }
                }
            };
            let job = SnapshotJob::Copy {
                volume,
                from,
                to: second.clone(),
                quiet,
            };
            work(&mut client, job)?;
            println!("The volume {second} is there. It belongs to no project.");
        }
        VolumeCommand::Forget {
            volume,
            snapshot,
            yes,
        } => {
            if !yes && !agrees(&format!("Delete the snapshot {snapshot} of {volume}?"))? {
                println!("Nothing deleted.");
                return Ok(());
            }
            snapshots::forget(&mut client, &volume, &snapshot)?;
            println!("{snapshot} is gone.");
        }
    }
    Ok(())
}

fn connect(paths: &Paths) -> io::Result<Client> {
    let client = Client::connect(&paths.control_socket)?;
    client.ok_or_else(|| io::Error::other("hideCore is not running: hidecore start"))
}

/// A volume that can be copied.
fn that_is_there(client: &mut Client, volume: &str) -> io::Result<VolumeNow> {
    let now = snapshots::now(client, volume)?;
    if let Some(why) = now.refused {
        return Err(io::Error::other(why));
    }
    if now.made.is_none() {
        return Err(io::Error::other(format!(
            "{volume} is deleted, and has snapshots: hidecore volume back {volume} SNAPSHOT \
             makes it again"
        )));
    }
    Ok(now)
}

fn find<'a>(now: &'a VolumeNow, volume: &str, snapshot: &str) -> io::Result<&'a VolumeSnapshot> {
    let mut all = now.snapshots.iter();
    let found = all.find(|one| one.snapshot.name == snapshot);
    found.ok_or_else(|| io::Error::other(format!("{volume} has no snapshot called {snapshot}")))
}

fn free_name(now: &VolumeNow) -> String {
    let all: Vec<Snapshot> = (now.snapshots.iter())
        .map(|one| one.snapshot.clone())
        .collect();
    machines::snapshot_name(&all)
}

/// Says what a copy takes and what the containers do for it, and asks where that takes long.
/// `None`: the user would rather not.
fn may_be_quiet(volume: &str, now: &VolumeNow, args: &QuietArgs) -> io::Result<Option<Quiet>> {
    println!("{}", snapshots::takes(volume, now));
    let writers = snapshots::of_those(now, |one| one.writes);
    if writers.is_empty() {
        return Ok(Some(Quiet::Short));
    }
    for one in snapshots::also(now) {
        println!("{one}");
    }
    let is_one = writers.len() == 1;
    let writers = names(writers);
    let stop = if is_one {
        format!("{writers} stops for this, and starts again.")
    } else {
        format!("{writers} stop for this, and start again.")
    };
    if args.stop {
        println!("{stop}");
        return Ok(Some(Quiet::Stop));
    }
    if args.pause && !is_over_in_time(now.clones, now.size) {
        return Err(io::Error::other(format!(
            "a copy of {volume} would take longer than 30 s, and no container is paused for \
             longer: use --stop"
        )));
    }
    if args.pause || is_short(now.clones, now.size) {
        let stands = if is_one { "stands" } else { "stand" };
        println!(
            "{writers} {stands} still meanwhile. {}",
            snapshots::AS_IF_THE_POWER_HAD_GONE
        );
        return Ok(Some(if args.pause {
            Quiet::Pause
        } else {
            Quiet::Short
        }));
    }
    if now.size > now.room {
        // The engine says so before it stops anything.
        return Ok(Some(Quiet::Stop));
    }
    if !io::stdin().is_terminal() {
        return Err(io::Error::other(format!(
            "nobody to ask: {volume} is in use, and more than 1 GB. --stop stops {writers} for \
             the copy, --pause has it stand still for 30 s at most"
        )));
    }
    println!("{stop}");
    Ok(agrees("Go on?")?.then_some(Quiet::Stop))
}

fn list(client: &mut Client, volume: Option<String>) -> io::Result<()> {
    let mut all = snapshots::kept(client)?;
    if let Some(volume) = &volume {
        all.retain(|one| one.volume == *volume);
    }
    if all.is_empty() {
        match volume {
            Some(volume) => {
                println!("{volume} has none: hidecore volume snapshot {volume} takes one.");
            }
            None => println!("There are none: hidecore volume snapshot VOLUME takes one."),
        }
        return Ok(());
    }
    let mut rows =
        vec![["VOLUME", "NAME", "TAKEN", "OF THE VOLUME MADE", "SIZE"].map(str::to_owned)];
    for one in all {
        let name = if one.is_there {
            one.volume
        } else {
            format!("{} (deleted)", one.volume)
        };
        for taken in one.snapshots {
            rows.push([
                name.clone(),
                taken.snapshot.name,
                show::moment(taken.snapshot.at),
                show::moment(taken.of.made),
                show::Size(taken.snapshot.size).to_string(),
            ]);
        }
    }
    let wide = |column: usize| rows.iter().map(|row| row[column].len()).max().unwrap_or(0);
    let (volume, name, taken, made) = (wide(0), wide(1), wide(2), wide(3));
    for [a, b, c, d, size] in &rows {
        println!("{a:volume$}  {b:name$}  {c:taken$}  {d:made$}  {size}");
    }
    println!("{}", snapshots::SIZES);
    Ok(())
}

/// Does it and shows how it goes.
fn work(client: &mut Client, job: SnapshotJob) -> io::Result<()> {
    let mut line = Line::default();
    let done = snapshots::work(client, job, |progress| line.show(&progress));
    line.end();
    done.map_err(|error| {
        if error.to_string().contains(TOO_LONG) {
            return io::Error::other(format!("{error}. With --stop they are stopped for it"));
        }
        error
    })
}

/// What `hidecore status` says of the snapshots, if there are any.
pub fn sum(client: &mut Client) -> Option<String> {
    let all = snapshots::kept(client).ok()?;
    let sizes = all.iter().flat_map(|one| &one.snapshots);
    let (count, size) = sizes.fold((0, 0), |(count, size), one| {
        (count + 1, size + one.snapshot.size)
    });
    let s = |count| if count == 1 { "" } else { "s" };
    (count > 0).then(|| {
        let (volumes, size) = (all.len(), show::Size(size));
        format!(
            "{count} snapshot{} of {volumes} volume{} hold {size} of files: hidecore volume \
             snapshots",
            s(count),
            s(volumes)
        )
    })
}
