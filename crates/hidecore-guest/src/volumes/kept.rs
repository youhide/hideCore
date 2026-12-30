//! Snapshots of Docker's volumes (ADR 0051). They are in a folder of hideCore's beside
//! Docker's, by the volume's name, and stay when that volume is deleted.
//!
//! The containers that write to a volume stand still while it is copied, and all that have it
//! are off while its files are exchanged. The agent sees to that by itself, so that they go on
//! whatever becomes of whoever asked. Those that it stops are written down first: if the
//! engine ends meanwhile, its next start has them run again ([`Volumes::start_again`]).

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant, SystemTime};

use bollard::Docker;
use bollard::errors::Error;
use bollard::models::{ContainerSummary, ContainerSummaryStateEnum, EventMessage, Volume};
use bollard::query_parameters::{
    EventsOptions, InspectContainerOptions, ListContainersOptions, ListVolumesOptions,
    RestartContainerOptions, StartContainerOptions, StopContainerOptions,
};
use futures_util::StreamExt;
use hidecore_core::machine::{STARTING, WRITING, check_snapshot_name};
use hidecore_core::volumes::{
    HELD, KeptVolume, NAMES, NewVolume, OfVolume, Program, Quiet, SnapshotJob, TOO_LONG, User,
    VolumeNow, VolumeSnapshot, WITHOUT_DEVICES, is_name, is_short, labels_of_copy,
};
use rustix::fs::{AtFlags, CWD, StatxFlags, statx, syncfs};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

use super::{Room, check_new, hand_to_docker};
use crate::copy::{self, Devices, How, measure};
use crate::ids::Owner;
use crate::places::{Engine, refused};
use crate::snapshots::{self, Asker, Beside, ROOT, Taken, given_up};

/// The longest that Docker may take for one thing: a container can be given hours to stop.
const PATIENCE: Duration = Duration::from_secs(6 * 60 * 60);

/// What the agent keeps of volumes between requests.
#[derive(Default)]
pub struct Volumes {
    /// Those with which something is done.
    busy: Mutex<HashSet<String>>,
    clones: OnceLock<bool>,
    /// The engine is about to end: nothing that takes a while may hold it up.
    closing: AtomicBool,
    /// Held while the file with the stopped containers changes.
    stopped: Mutex<()>,
}

/// Has a volume and its snapshots to itself.
struct Busy<'a> {
    volumes: &'a Volumes,
    volume: String,
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        let mut busy = self.volumes.busy.lock().expect("never poisoned");
        busy.remove(&self.volume);
    }
}

/// The engine, for one that may wait.
struct At<'a> {
    engine: &'a Engine,
    docker: Docker,
    runtime: Handle,
}

/// A volume, as Docker has it.
struct Found {
    files: PathBuf,
    made: u64,
    labels: HashMap<String, String>,
    /// Why there is no snapshot of it.
    refused: Option<String>,
}

/// A container that has a volume.
#[derive(Clone)]
struct Has {
    id: String,
    runs: Program,
    state: ContainerSummaryStateEnum,
    /// Whether it has it for writing.
    may_write: bool,
    also: Vec<String>,
}

impl Has {
    fn read(container: ContainerSummary, volume: &str) -> Option<Self> {
        let mounts = container.mounts.unwrap_or_default();
        let writable = |name: &str| {
            let mut mounts = mounts.iter();
            mounts.any(|mount| mount.name.as_deref() == Some(name) && mount.rw != Some(false))
        };
        let names = mounts.iter().filter_map(|mount| mount.name.as_deref());
        let names: BTreeSet<_> = names.collect();
        if !names.contains(volume) {
            return None;
        }
        let id = container.id.unwrap_or_default();
        let name = container.names.unwrap_or_default().into_iter().next();
        let also = names.iter().filter(|name| **name != volume);
        Some(Self {
            runs: Program {
                container: name.map_or_else(
                    || id.chars().take(12).collect(),
                    |name| name.trim_start_matches('/').to_owned(),
                ),
                image: container.image.unwrap_or_default(),
                image_id: container.image_id.unwrap_or_default(),
            },
            state: container.state.unwrap_or(ContainerSummaryStateEnum::EMPTY),
            may_write: writable(volume),
            also: also
                .filter(|name| writable(name))
                .map(|name| (*name).to_owned())
                .collect(),
            id,
        })
    }

    fn name(&self) -> &str {
        &self.runs.container
    }

    /// One that is paused does not write.
    fn writes(&self) -> bool {
        use ContainerSummaryStateEnum::{RESTARTING, RUNNING};
        self.may_write && matches!(self.state, RUNNING | RESTARTING)
    }

    fn is_up(&self) -> bool {
        use ContainerSummaryStateEnum::{PAUSED, RESTARTING, RUNNING};
        matches!(self.state, RUNNING | RESTARTING | PAUSED)
    }
}

/// Which containers get a volume while something is done with it, also one that is gone by the
/// time that somebody looks.
struct Watching {
    told: mpsc::Receiver<EventMessage>,
    task: JoinHandle<()>,
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Watching {
    /// Those that could write to it.
    fn came(&self) -> Vec<String> {
        let came = self.told.try_iter().filter_map(|event| {
            let mut about = event.actor?.attributes?;
            let may_write = about.get("read/write").is_none_or(|may| may != "false");
            about.remove("container").filter(|_| may_write)
        });
        came.collect()
    }
}

impl<'a> At<'a> {
    fn new(engine: &'a Engine) -> io::Result<Self> {
        Ok(Self {
            engine,
            docker: engine.docker()?.with_timeout(PATIENCE),
            runtime: Handle::current(),
        })
    }

    fn ask<T>(&self, answer: impl Future<Output = Result<T, Error>>) -> io::Result<T> {
        self.runtime.block_on(answer).map_err(refused)
    }

    fn volume(&self, name: &str) -> io::Result<Option<Found>> {
        if !is_name(name) {
            return Err(io::Error::other(NAMES));
        }
        let volume = match self.runtime.block_on(self.docker.inspect_volume(name)) {
            Err(Error::DockerResponseServerError {
                status_code: 404, ..
            }) => return Ok(None),
            found => found.map_err(refused)?,
        };
        let elsewhere = is_elsewhere(&volume);
        let files = (self.engine.here)(Path::new(&volume.mountpoint));
        Ok(Some(Found {
            made: if elsewhere {
                0
            } else {
                made(files.parent().unwrap_or(&files))?
            },
            files,
            labels: volume.labels,
            refused: elsewhere.then(|| {
                format!(
                    "there is no snapshot of {name}: its files are on another computer, or there \
                     only while a container uses them. Exporting it works"
                )
            }),
        }))
    }

    /// A volume that can have snapshots.
    fn found(&self, name: &str) -> io::Result<Found> {
        let found = self.volume(name)?;
        let found = found.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("there is no volume named {name}"),
            )
        })?;
        match found.refused {
            Some(why) => Err(io::Error::other(why)),
            None => Ok(found),
        }
    }

    /// The containers that have a volume, the oldest first.
    fn having(&self, volume: &str) -> io::Result<Vec<Has>> {
        let which = ListContainersOptions {
            all: true,
            filters: Some([("volume".to_owned(), vec![volume.to_owned()])].into()),
            ..ListContainersOptions::default()
        };
        let all = self.ask(self.docker.list_containers(Some(which)))?;
        let mut all: Vec<_> = all
            .into_iter()
            .filter_map(|one| Has::read(one, volume))
            .collect();
        // Docker has the newest first, also among those of the same second, which is all that
        // it says of the time.
        all.reverse();
        Ok(all)
    }

    /// Whether Docker deletes a container when it stops.
    fn goes(&self, container: &Has) -> io::Result<bool> {
        let details = self
            .docker
            .inspect_container(&container.id, None::<InspectContainerOptions>);
        let host = self.ask(details)?.host_config;
        Ok(host.and_then(|host| host.auto_remove) == Some(true))
    }

    fn check_they_stay(&self, containers: &[Has]) -> io::Result<()> {
        for one in containers {
            if self.goes(one)? {
                return Err(io::Error::other(format!(
                    "Docker deletes {} when it stops, so it could not be started again",
                    one.name()
                )));
            }
        }
        Ok(())
    }

    fn watch(&self, volume: &str) -> Watching {
        let filter = |name: &str, value: &str| (name.to_owned(), vec![value.to_owned()]);
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let now = now.unwrap_or_default();
        let which = EventsOptions {
            // Also what comes before Docker answers, but not what came in this second before.
            since: Some(format!("{}.{:09}", now.as_secs(), now.subsec_nanos())),
            filters: Some(
                [
                    filter("type", "volume"),
                    filter("event", "mount"),
                    filter("volume", volume),
                ]
                .into(),
            ),
            ..EventsOptions::default()
        };
        let (tell, told) = mpsc::channel();
        let mut events = Box::pin(self.docker.clone().events(Some(which)));
        let task = self.runtime.spawn(async move {
            while let Some(Ok(event)) = events.next().await {
                if tell.send(event).is_err() {
                    return;
                }
            }
        });
        Watching { told, task }
    }

    /// Fails if a container may have written to the volume during the copy. `known` are those
    /// that had it before, and stand still or are off.
    fn nobody_wrote(&self, volume: &str, known: &[Has], watching: &Watching) -> io::Result<()> {
        let now = self.having(volume)?;
        let writes = now.iter().find(|one| one.writes());
        let name = writes.map(|one| one.name().to_owned()).or_else(|| {
            let is_new = |id: &String| known.iter().all(|one| one.id != *id);
            let came = watching.came().into_iter().find(is_new)?;
            let named = now.iter().find(|one| one.id == came);
            Some(named.map_or("a container".to_owned(), |one| one.name().to_owned()))
        });
        name.map_or(Ok(()), |name| {
            Err(io::Error::other(format!(
                "{name} began to use {volume} during the copy, which may not be whole"
            )))
        })
    }

    fn start(&self, id: &str) -> io::Result<()> {
        let started = self
            .docker
            .start_container(id, None::<StartContainerOptions>);
        // It is no error if it runs already.
        self.ask(started).map(drop)
    }
}

/// Whether its files are on another computer, or there only while a container uses them.
fn is_elsewhere(volume: &Volume) -> bool {
    volume.driver != "local" || volume.options.contains_key("device")
}

/// When a folder was made. One that is there already changes, so its other times say nothing.
fn made(folder: &Path) -> io::Result<u64> {
    let times = StatxFlags::BTIME | StatxFlags::CTIME;
    let status = statx(CWD, folder, AtFlags::SYMLINK_NOFOLLOW, times)?;
    let knows = status.stx_mask & StatxFlags::BTIME.bits() != 0;
    let made = if knows {
        status.stx_btime
    } else {
        status.stx_ctime
    };
    Ok(made.tv_sec.try_into().unwrap_or_default())
}

/// Whether files of `size` bytes stay in memory once they are read, and a copy of them, too.
fn fits_in_memory(size: u64) -> bool {
    let all = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    hidecore_core::guest::MemInfo::parse(&all).available / 2 >= size
}

/// What there is to say at the end, of what was done and of containers that did not go on.
fn settle<T>(done: io::Result<T>, left: &[String]) -> io::Result<T> {
    if left.is_empty() {
        return done;
    }
    let left = left.join("; ");
    Err(io::Error::other(match done {
        Ok(_) => format!("it was done, but {left}"),
        Err(error) => format!("{error}; and {left}"),
    }))
}

fn may_be_new(place: &Path, volume: &str, snapshot: &str) -> io::Result<()> {
    check_snapshot_name(snapshot).map_err(io::Error::other)?;
    if snapshots::folder(place, snapshot).exists() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{volume} has a snapshot called {snapshot} already"),
        ));
    }
    Ok(())
}

fn find(place: &Path, volume: &str, snapshot: &str) -> io::Result<Taken> {
    let mut all = snapshots::list(place).into_iter();
    all.find(|taken| taken.snapshot.name == snapshot)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{volume} has no snapshot called {snapshot}"),
            )
        })
}

fn list(place: &Path) -> Vec<VolumeSnapshot> {
    let all = snapshots::list(place).into_iter();
    all.map(|taken| VolumeSnapshot {
        snapshot: taken.snapshot,
        of: taken.volume.unwrap_or_default(),
    })
    .collect()
}

impl Volumes {
    /// Does it, on a thread that may wait, of a runtime that runs.
    pub fn work(&self, engine: &Engine, job: &SnapshotJob, asker: &mut Asker) -> io::Result<()> {
        prepare(&engine.snapshots)?;
        let at = At::new(engine)?;
        match job {
            SnapshotJob::Take {
                volume,
                snapshot,
                quiet,
            } => self.take(&at, volume, snapshot, *quiet, asker),
            SnapshotJob::Back {
                volume,
                snapshot,
                keep,
            } => self.back(&at, volume, snapshot, keep.as_deref(), asker),
            SnapshotJob::Copy {
                volume,
                from,
                to,
                quiet,
            } => self.copy(&at, volume, from.as_deref(), to, *quiet, asker),
        }
    }

    /// The snapshots of all volumes, also of those that are gone.
    pub fn all(&self, engine: &Engine) -> io::Result<Vec<KeptVolume>> {
        let folders = match fs::read_dir(&engine.snapshots) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            folders => folders?,
        };
        let mut all = Vec::new();
        for folder in folders {
            let folder = folder?;
            let Ok(volume) = folder.file_name().into_string() else {
                continue;
            };
            let snapshots = list(&folder.path());
            if is_name(&volume) && !snapshots.is_empty() {
                all.push(KeptVolume {
                    volume,
                    is_there: false,
                    snapshots,
                });
            }
        }
        if all.is_empty() {
            return Ok(all);
        }
        let at = At::new(engine)?;
        let there = at.ask(at.docker.list_volumes(None::<ListVolumesOptions>))?;
        let there = there.volumes.unwrap_or_default();
        let there: HashSet<_> = there.into_iter().map(|volume| volume.name).collect();
        for one in &mut all {
            one.is_there = there.contains(&one.volume);
        }
        all.sort_by(|a, b| a.volume.cmp(&b.volume));
        Ok(all)
    }

    /// What the files of each volume take, in bytes. One whose files are elsewhere, or cannot be
    /// read, is left out.
    pub fn sizes(&self, engine: &Engine) -> io::Result<BTreeMap<String, u64>> {
        let at = At::new(engine)?;
        let all = at.ask(at.docker.list_volumes(None::<ListVolumesOptions>))?;
        let mut sizes = BTreeMap::new();
        for volume in all.volumes.unwrap_or_default() {
            if is_elsewhere(&volume) {
                continue;
            }
            let files = (engine.here)(Path::new(&volume.mountpoint));
            match measure(&files, &|| self.closing()) {
                Ok(all) => drop(sizes.insert(volume.name, all.bytes)),
                Err(error) if self.closing() => return Err(error),
                Err(_) => {}
            }
        }
        Ok(sizes)
    }

    pub fn now(&self, engine: &Engine, volume: &str) -> io::Result<VolumeNow> {
        prepare(&engine.snapshots)?;
        let at = At::new(engine)?;
        let found = at.volume(volume)?;
        let snapshots = list(&engine.snapshots.join(volume));
        if found.is_none() && snapshots.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("there is no volume named {volume}, nor a snapshot of one"),
            ));
        }
        let size = match &found {
            Some(found) if found.refused.is_none() => {
                measure(&found.files, &|| self.closing())?.bytes
            }
            _ => 0,
        };
        let mut containers = Vec::new();
        for one in at.having(volume)? {
            containers.push(User {
                is_up: one.is_up(),
                writes: one.writes(),
                goes: at.goes(&one)?,
                runs: one.runs,
                also: one.also,
            });
        }
        let (made, labels, refused) = found.map_or_else(Default::default, |found| {
            (Some(found.made), found.labels, found.refused)
        });
        Ok(VolumeNow {
            made,
            refused,
            labels,
            clones: self.clones(engine),
            size,
            room: snapshots::room(&engine.snapshots)?,
            containers,
            snapshots,
        })
    }

    /// Deletes a snapshot. It is gone at once; its space comes back in the background.
    pub fn forget(&self, engine: &Engine, volume: &str, snapshot: &str) -> io::Result<()> {
        if !is_name(volume) {
            return Err(io::Error::other(NAMES));
        }
        let _work = self.begin(volume)?;
        let place = engine.snapshots.join(volume);
        find(&place, volume, snapshot)?;
        snapshots::delete(&engine.snapshots, &place, snapshot)
    }

    /// From here on nothing that takes a while holds the engine up.
    pub fn close(&self) {
        self.closing.store(true, Ordering::SeqCst);
    }

    fn closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }

    /// Whether what takes a while is to end: nobody waits for it any more, or the engine ends.
    fn gives_up(&self, gone: &AtomicBool) -> bool {
        gone.load(Ordering::SeqCst) || self.closing()
    }

    fn clones(&self, engine: &Engine) -> bool {
        *self
            .clones
            .get_or_init(|| snapshots::clones(&engine.snapshots))
    }

    fn begin(&self, volume: &str) -> io::Result<Busy<'_>> {
        let mut busy = self.busy.lock().expect("never poisoned");
        if !busy.insert(volume.to_owned()) {
            return Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                format!("something else is being done with {volume}: try again when that is over"),
            ));
        }
        Ok(Busy {
            volumes: self,
            volume: volume.to_owned(),
        })
    }

    fn take(
        &self,
        at: &At,
        volume: &str,
        snapshot: &str,
        quiet: Quiet,
        asker: &mut Asker,
    ) -> io::Result<()> {
        let found = at.found(volume)?;
        let _work = self.begin(volume)?;
        let (all, place) = (&at.engine.snapshots, at.engine.snapshots.join(volume));
        may_be_new(&place, volume, snapshot)?;
        let containers = at.having(volume)?.into_iter().map(|one| one.runs).collect();
        let ((beside, size, missing), left) = self.quietly(
            at,
            volume,
            &found.files,
            quiet,
            asker,
            |asker, stop, total| {
                let beside = Beside::new(all)?;
                asker.step(format!("Copying {volume}"));
                let (size, missing) = copy_files(&found.files, &beside.root(), total, stop, asker)?;
                Ok((beside, size, missing))
            },
        )?;
        asker.step(WRITING);
        let taken = Taken {
            volume: Some(OfVolume {
                made: found.made,
                labels: found.labels,
                containers,
                without_devices: missing,
            }),
            ..Taken::new(snapshot, size, Owner::default())
        };
        let gone = asker.gone;
        let made = beside.become_snapshot(&place, &taken, &|| self.gives_up(gone));
        settle(made, &left)
    }

    fn copy(
        &self,
        at: &At,
        volume: &str,
        from: Option<&str>,
        to: &str,
        quiet: Quiet,
        asker: &mut Asker,
    ) -> io::Result<()> {
        let Some(snapshot) = from else {
            let found = at.found(volume)?;
            let _work = self.begin(volume)?;
            let room = self.room_for(at, to)?;
            let ((), left) = self.quietly(
                at,
                volume,
                &found.files,
                quiet,
                asker,
                |asker, stop, total| {
                    asker.step(format!("Copying {volume}"));
                    let (_, missing) = copy_files(&found.files, &room.files(), total, stop, asker)?;
                    say_missing(missing, asker);
                    Ok(())
                },
            )?;
            let new = NewVolume {
                name: to.to_owned(),
                labels: labels_of_copy(found.labels),
            };
            return settle(self.hand_over(at, new, room, asker), &left);
        };
        if !is_name(volume) {
            return Err(io::Error::other(NAMES));
        }
        let _work = self.begin(volume)?;
        let of = find(&at.engine.snapshots.join(volume), volume, snapshot)?.volume;
        let new = NewVolume {
            name: to.to_owned(),
            labels: labels_of_copy(of.unwrap_or_default().labels),
        };
        self.make_of(at, volume, snapshot, new, asker)
    }

    /// Makes a volume of a snapshot.
    fn make_of(
        &self,
        at: &At,
        volume: &str,
        snapshot: &str,
        new: NewVolume,
        asker: &mut Asker,
    ) -> io::Result<()> {
        let gone = asker.gone.clone();
        let stop = || self.gives_up(&gone);
        let from = snapshots::folder(&at.engine.snapshots.join(volume), snapshot).join(ROOT);
        let total = self.takes(at, &from, &stop, asker)?;
        let room = self.room_for(at, &new.name)?;
        asker.step(format!("Copying {snapshot}"));
        let (_, missing) = copy_files(&from, &room.files(), total, &stop, asker)?;
        say_missing(missing, asker);
        self.hand_over(at, new, room, asker)
    }

    /// Has Docker make a volume of the files in `room`.
    fn hand_over(
        &self,
        at: &At,
        new: NewVolume,
        room: Arc<Room>,
        asker: &mut Asker,
    ) -> io::Result<()> {
        asker.step(WRITING);
        room.mark()?;
        if self.gives_up(asker.gone) {
            return Err(given_up());
        }
        let made = hand_to_docker(at.engine, &at.docker, new, &room);
        at.runtime.block_on(made)
    }

    /// Where the files of a new volume go until it is whole.
    fn room_for(&self, at: &At, name: &str) -> io::Result<Arc<Room>> {
        if !is_name(name) {
            return Err(io::Error::other(NAMES));
        }
        at.runtime.block_on(check_new(&at.docker, name))?;
        let room = Room::new(&at.engine.filling, name)?;
        // The copy makes it, with the rights of the original.
        fs::remove_dir(room.files())?;
        Ok(Arc::new(room))
    }

    /// What a whole copy of `from` takes, after a look at whether there is room for that. `None`:
    /// the disk clones, so it takes nothing.
    fn takes(
        &self,
        at: &At,
        from: &Path,
        stop: &dyn Fn() -> bool,
        asker: &Asker,
    ) -> io::Result<Option<u64>> {
        if self.clones(at.engine) {
            return Ok(None);
        }
        let size = measure(from, stop)?.bytes;
        asker.has_room(size, &at.engine.snapshots)?;
        Ok(Some(size))
    }

    /// Has `copy` read a volume's files while no container writes to them. What was made is
    /// there also where one of them did not go on, which the second says.
    fn quietly<T>(
        &self,
        at: &At,
        volume: &str,
        files: &Path,
        quiet: Quiet,
        asker: &mut Asker,
        copy: impl FnOnce(&mut Asker, &dyn Fn() -> bool, Option<u64>) -> io::Result<T>,
    ) -> io::Result<(T, Vec<String>)> {
        let gone = asker.gone.clone();
        let given_up = || self.gives_up(&gone);
        let total = self.takes(at, files, &given_up, asker)?;
        let watching = at.watch(volume);
        let mut writers = at.having(volume)?;
        writers.retain(Has::writes);
        if writers.is_empty() {
            let made = copy(asker, &given_up, total)?;
            at.nobody_wrote(volume, &writers, &watching)?;
            return Ok((made, Vec::new()));
        }
        let (made, left) = if quiet == Quiet::Stop {
            at.check_they_stay(&writers)?;
            let (stopped, went) = self.stop(at, &writers, &given_up, asker);
            let made = went.and_then(|()| {
                let made = copy(asker, &given_up, total)?;
                at.nobody_wrote(volume, &writers, &watching)?;
                Ok(made)
            });
            (made, self.go_on(at, &stopped, asker))
        } else {
            let size = total.unwrap_or_default();
            if quiet == Quiet::Short && !is_short(total.is_none(), size) {
                return Err(io::Error::other(format!(
                    "{volume} is in use, and a copy of it takes long: its containers have to be \
                     paused or stopped for that"
                )));
            }
            if total.is_some() && fits_in_memory(size) {
                // So that nothing waits for the disk while they stand still.
                asker.step(format!("Reading {volume}"));
                copy::read(files, &given_up)?;
            }
            // What they wrote, while they go on.
            syncfs(File::open(files)?)?;
            hold(at, volume, &writers, &given_up, asker, |asker, stop| {
                let made = copy(asker, stop, total)?;
                at.nobody_wrote(volume, &writers, &watching)?;
                Ok(made)
            })
        };
        match made {
            Ok(made) => Ok((made, left)),
            Err(error) => settle(Err(error), &left),
        }
    }

    fn back(
        &self,
        at: &At,
        volume: &str,
        snapshot: &str,
        keep: Option<&str>,
        asker: &mut Asker,
    ) -> io::Result<()> {
        let found = at.volume(volume)?;
        let _work = self.begin(volume)?;
        let place = at.engine.snapshots.join(volume);
        let taken = find(&place, volume, snapshot)?;
        let Some(found) = found else {
            let new = NewVolume {
                name: volume.to_owned(),
                // All of them, so that a project takes it for its own.
                labels: taken.volume.unwrap_or_default().labels,
            };
            return self.make_of(at, volume, snapshot, new, asker);
        };
        if let Some(why) = found.refused {
            return Err(io::Error::other(why));
        }
        if let Some(keep) = keep {
            may_be_new(&place, volume, keep)?;
        }
        let gone = asker.gone.clone();
        let stop = || self.gives_up(&gone);
        let up = || -> io::Result<Vec<Has>> {
            let mut all = at.having(volume)?;
            all.retain(Has::is_up);
            Ok(all)
        };
        // Before the work, and again before anything is stopped.
        at.check_they_stay(&up()?)?;
        let from = snapshots::folder(&place, snapshot).join(ROOT);
        let total = self.takes(at, &from, &stop, asker)?;
        let now = match keep {
            Some(keep) => Some((keep, measure(&found.files, &stop)?.bytes)),
            None => None,
        };
        let beside = Beside::new(&at.engine.snapshots)?;
        asker.step(format!("Copying {snapshot}"));
        let (_, missing) = copy_files(&from, &beside.root(), total, &stop, asker)?;
        say_missing(missing, asker);
        asker.step(WRITING);
        // While they still run: there is less to wait for once they are off.
        beside.settle()?;

        let containers: Vec<_> = at.having(volume)?.into_iter().map(|one| one.runs).collect();
        let having = up()?;
        at.check_they_stay(&having)?;
        let (stopped, went) = self.stop(at, &having, &stop, asker);
        let went = went.and_then(|()| {
            // The last moment at which it can be given up.
            if stop() {
                return Err(given_up());
            }
            let now = now.map(|(name, size)| Taken {
                volume: Some(OfVolume {
                    made: found.made,
                    labels: found.labels,
                    containers,
                    without_devices: 0,
                }),
                ..Taken::new(name, size, Owner::default())
            });
            beside.become_files(&found.files, &place, now.as_ref())
        });
        let mut left = Vec::new();
        if went.is_ok() {
            // Whoever began between the stop and the exchange has the files from before.
            match up() {
                Ok(early) => left.extend(early.iter().filter_map(|one| again(at, one, asker))),
                Err(error) => left.push(error.to_string()),
            }
        }
        left.extend(self.go_on(at, &stopped, asker));
        settle(went, &left)
    }

    /// Stops containers, the newest first: those that others need are often the older ones.
    /// Returns those that are to be started again, whatever comes of it.
    fn stop(
        &self,
        at: &At,
        containers: &[Has],
        given_up_now: &dyn Fn() -> bool,
        asker: &mut Asker,
    ) -> (Vec<Has>, io::Result<()>) {
        let mut stopped = Vec::new();
        let mut went = Ok(());
        for one in containers.iter().rev() {
            if given_up_now() {
                went = Err(given_up());
                break;
            }
            // Each on its own: one that is not stopped after all is not to start with the
            // engine, when the user may have stopped it since.
            let noted = self.note(at.engine, |all| {
                all.insert(one.id.clone());
            });
            if let Err(error) = noted {
                went = Err(error);
                break;
            }
            asker.step(format!("Stopping {}", one.name()));
            // Also one that did not say that it did.
            stopped.push(one.clone());
            let stopping = at
                .docker
                .stop_container(&one.id, None::<StopContainerOptions>);
            if let Err(error) = at.ask(stopping) {
                went = Err(io::Error::other(format!(
                    "{} did not stop: {error}",
                    one.name()
                )));
                break;
            }
        }
        stopped.reverse();
        (stopped, went)
    }

    /// Starts containers again, the oldest first. Returns what did not work.
    fn go_on(&self, at: &At, stopped: &[Has], asker: &mut Asker) -> Vec<String> {
        let mut left = Vec::new();
        for one in stopped {
            // They are written down, for the engine's next start.
            if self.closing() {
                return left;
            }
            asker.step(format!("{STARTING}{}", one.name()));
            if let Err(error) = at.start(&one.id) {
                left.push(format!("{} did not start again: {error}", one.name()));
            }
        }
        let noted = self.note(at.engine, |all| {
            all.retain(|id| stopped.iter().all(|one| one.id != *id));
        });
        if let Err(error) = noted {
            left.push(error.to_string());
        }
        left
    }

    /// Changes which containers are written down as stopped for this.
    fn note(&self, engine: &Engine, change: impl FnOnce(&mut BTreeSet<String>)) -> io::Result<()> {
        let _file = self.stopped.lock().expect("never poisoned");
        let file = noted_in(&engine.snapshots);
        let mut all = noted(engine)?;
        change(&mut all);
        if all.is_empty() {
            return match fs::remove_file(&file) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        snapshots::write(&file, &all)?;
        // Its name, too: the engine may end right after.
        File::open(file.parent().unwrap_or(&file))?.sync_all()
    }

    /// Starts the containers that were off for a volume when the engine ended. Returns what
    /// there is to say.
    pub fn start_again(&self, engine: &Engine) -> io::Result<Vec<String>> {
        let at = At::new(engine)?;
        let mut said = Vec::new();
        let all = noted(engine)?;
        for id in &all {
            let short: String = id.chars().take(12).collect();
            said.push(match at.start(id) {
                Ok(()) => format!("{short} runs again, after a snapshot that was interrupted"),
                Err(error) => format!("{short} does not run again: {error}"),
            });
        }
        self.note(engine, |now| now.retain(|id| !all.contains(id)))?;
        Ok(said)
    }
}

/// Whether an engine that ended left containers to start again, which were off for a volume.
/// `all` is the folder of the snapshots.
pub fn has_stopped(all: &Path) -> bool {
    noted_in(all).exists()
}

/// Sees to what a crash left of snapshots, before Docker looks at its volumes. What it returns
/// is of no use any more.
pub fn recover(all: &Path) -> io::Result<Vec<PathBuf>> {
    prepare(all)?;
    snapshots::recover(all)
}

/// Nobody else looks in: it is what was only in volumes.
fn prepare(all: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;

    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(all)
}

/// Beside the folder of the snapshots, where every name may be a volume's.
fn noted_in(all: &Path) -> PathBuf {
    all.with_file_name("stopped-for-volumes.json")
}

fn noted(engine: &Engine) -> io::Result<BTreeSet<String>> {
    match fs::read(noted_in(&engine.snapshots)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        // One that is broken says nothing.
        text => Ok(serde_json::from_slice(&text?).unwrap_or_default()),
    }
}

/// Has containers stand still for as long as `copy` takes, and for [`HELD`] at most. The second
/// is what did not go on.
fn hold<T>(
    at: &At,
    volume: &str,
    containers: &[Has],
    given_up_now: &dyn Fn() -> bool,
    asker: &mut Asker,
    copy: impl FnOnce(&mut Asker, &dyn Fn() -> bool) -> io::Result<T>,
) -> (io::Result<T>, Vec<String>) {
    let begun = Instant::now();
    let was_late = Cell::new(false);
    let mut held = Vec::new();
    let mut went = Ok(());
    // The newest first, as for a stop.
    for one in containers.iter().rev() {
        if given_up_now() {
            went = Err(given_up());
            break;
        }
        asker.step(format!("Pausing {}", one.name()));
        // It may come to it although Docker says that it did not.
        held.push(one);
        if let Err(error) = at.ask(at.docker.pause_container(&one.id)) {
            went = Err(io::Error::other(format!(
                "{} did not pause: {error}",
                one.name()
            )));
            break;
        }
    }
    let stop = || {
        if begun.elapsed() >= HELD {
            was_late.set(true);
        }
        was_late.get() || given_up_now()
    };
    let made = went.and_then(|()| copy(asker, &stop));
    let made = made.map_err(|error| {
        if was_late.get() && !given_up_now() {
            io::Error::other(format!("{volume} {TOO_LONG}"))
        } else {
            error
        }
    });
    let mut left = Vec::new();
    for one in held.into_iter().rev() {
        asker.step(format!("Resuming {}", one.name()));
        if let Err(error) = at.ask(at.docker.unpause_container(&one.id)) {
            // It may have ended, or somebody else was faster.
            let now = at.having(volume);
            let is_paused = |all: Vec<Has>| {
                let mut all = all.iter();
                all.any(|now| now.id == one.id && now.state == ContainerSummaryStateEnum::PAUSED)
            };
            if now.map_or(true, is_paused) {
                left.push(format!("{} still stands still: {error}", one.name()));
            }
        }
    }
    (made, left)
}

/// Returns what the files take, and how many devices are missing.
fn copy_files(
    from: &Path,
    to: &Path,
    total: Option<u64>,
    stop: &dyn Fn() -> bool,
    asker: &mut Asker,
) -> io::Result<(u64, u64)> {
    let missing = Cell::new(0);
    let one_more = || missing.set(missing.get() + 1);
    let how = How {
        whose: &|id| id,
        stop,
        count: &|_| (),
        devices: Devices::Made(&one_more),
        most_names: copy::MOST_NAMES,
    };
    let size = asker.copy(from, to, total, &how)?;
    Ok((size, missing.get()))
}

fn say_missing(missing: u64, asker: &mut Asker) {
    if missing > 0 {
        asker.step(format!("{missing} {WITHOUT_DEVICES}"));
    }
}

/// Starts a container that runs once more. Returns what did not work.
fn again(at: &At, one: &Has, asker: &mut Asker) -> Option<String> {
    let name = one.name();
    asker.step(format!("{STARTING}{name}"));
    let done = match at.goes(one) {
        Ok(true) => {
            return Some(format!(
                "{name} came meanwhile, and has the files from before"
            ));
        }
        Ok(false) => at.ask(
            at.docker
                .restart_container(&one.id, None::<RestartContainerOptions>),
        ),
        Err(error) => Err(error),
    };
    done.err()
        .map(|error| format!("{name} may have the files from before: {error}"))
}
