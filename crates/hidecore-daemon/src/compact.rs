//! Giving the space back that the engine's disk no longer needs, when the user asks for it
//! (ADR 0033, 8): the engine stops, a copy of the disk's file is made where there is room, the
//! disk is compacted, and the engine comes back. The copy goes only if that worked, and once all
//! that was there before is, by its names, and ext4 finds nothing wrong with any file or folder.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use hidecore_client::docker::{self, text};
use hidecore_core::disk::{
    self, CHECKING, COMPACTING, COMPARING, COPY_FOLDER, COPYING, Compacted, CopyPlace, DiskUse,
    GIVING, LOOKING, STARTING, STOPPING, Stage, TELLING,
};
use hidecore_core::guest::{AGENT_PORT, AgentMessage, HostMessage};
use hidecore_core::machine::Progress;
use hidecore_core::protocol::ServerMessage;
use hidecore_core::wsl::Room;
use hidecore_platform::Drive;
use hidecore_platform::ipc::Stream;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::agent::Agent;
use crate::control::send;
use crate::engine::{Backend, Engine};

/// What stays free on a drive that gets a copy, and what has to be free where the disk is:
/// Windows does badly without, whatever hideCore does.
const LEFT: u64 = 5_000_000_000;

/// How long the disk is written to at most once its system was ended: it took 1.5 s.
const SETTLES: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 10 });
/// How long the agent may take to say which machines there are.
const ANSWER: Duration = Duration::from_secs(10);
/// How often a copy is compared before it is given up.
const COMPARES: usize = 5;

/// The disk of an engine that does not give space back by itself. Every call blocks.
pub trait Disk: Send + Sync {
    /// Its file.
    fn file(&self) -> PathBuf;
    /// Fails where this computer cannot do it, and says what helps.
    fn can_compact(&self) -> io::Result<()>;
    /// What is in it.
    fn room(&self) -> io::Result<Room>;
    /// The same, once it was told what is free. The engine may run. `tell` hears how much is done,
    /// and says whether to go on: if not, this is `None`.
    fn trim(&self, tell: &mut dyn FnMut(u64, u64) -> bool) -> io::Result<Option<Room>>;
    /// The same as [`Self::room`], once the file system has read what it knows of every file. The
    /// engine may run.
    fn look(&self) -> io::Result<Room>;
    /// Who else has to wait meanwhile.
    fn others(&self) -> io::Result<Vec<String>>;
    /// Makes a file for a copy in `folder`, with a name that nothing has there, and writes it down.
    fn new_copy(&self, folder: &Path, before: &Kept) -> io::Result<Copied>;
    /// Ends what writes the file, and copies it. `tell` hears how much is done.
    fn copy(&self, to: &mut Copied, tell: &mut dyn FnMut(u64, u64)) -> io::Result<()>;
    /// Compares a copy with the file, and puts right what differs. How many places did.
    fn compare(&self, copy: &Copied, tell: &mut dyn FnMut(u64, u64)) -> io::Result<usize>;
    fn compact(&self) -> io::Result<()>;
    /// The copy that is written down as being there. Fails where that cannot be read, and says
    /// where to look.
    fn copied(&self) -> io::Result<Option<Copied>>;
    /// Takes what cannot be read out of the way. Where it is now.
    fn put_note_aside(&self) -> io::Result<PathBuf>;
    fn note(&self, copied: &Copied) -> io::Result<()>;
    /// Deletes a copy, and what was written down of it. Another file that has its name stays,
    /// and this logs so.
    fn forget(&self, copied: &Copied) -> io::Result<()>;
}

/// A copy of the disk's file.
pub type Copied = disk::Copied<Kept>;

/// What is to be there again afterwards.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    containers: BTreeSet<String>,
    images: BTreeSet<String>,
    volumes: BTreeSet<String>,
    machines: BTreeSet<String>,
    /// How many errors the file system had found by then.
    errors: u64,
}

/// Says what Docker has. It starts the engine.
pub type Look = Arc<dyn Fn() -> io::Result<Kept> + Send + Sync>;

impl Kept {
    /// What the Docker behind `socket` has, without the containers that delete themselves when
    /// they stop.
    pub fn look(socket: &Path) -> io::Result<Self> {
        let docker = docker::Engine::connect(socket)?;
        let mut kept = Self::default();
        let mut own_volumes = BTreeSet::new();
        let containers = docker.get("/containers/json", &[("all", "true")])?;
        for container in containers.as_array().into_iter().flatten() {
            let id = text(&container["Id"]);
            if container["State"] != "running" && container["State"] != "paused" {
                kept.containers.insert(id);
                continue;
            }
            let Some(inside) = docker.find(&format!("/containers/{id}/json"))? else {
                continue;
            };
            if inside["HostConfig"]["AutoRemove"] != true {
                kept.containers.insert(id);
                continue;
            }
            // Those that Docker named for it go with it.
            let mounts = inside["Mounts"].as_array().into_iter().flatten();
            own_volumes.extend(mounts.map(|mount| text(&mount["Name"])));
        }
        let images = docker.get("/images/json", &[])?;
        for image in images.as_array().into_iter().flatten() {
            kept.images.insert(text(&image["Id"]));
        }
        let volumes = docker.get("/volumes", &[])?;
        for volume in volumes["Volumes"].as_array().into_iter().flatten() {
            let name = text(&volume["Name"]);
            if !(own_volumes.contains(&name) && is_anonymous(&name)) {
                kept.volumes.insert(name);
            }
        }
        Ok(kept)
    }

    /// What of this `now` does not have, for the user to read. `None` if it has everything.
    fn missing(&self, now: &Self) -> Option<String> {
        let gone = [
            (&self.containers, &now.containers, "container"),
            (&self.images, &now.images, "image"),
            (&self.volumes, &now.volumes, "volume"),
            (&self.machines, &now.machines, "machine"),
        ];
        let gone: Vec<_> = gone
            .into_iter()
            .filter_map(|(before, now, what)| match before.difference(now).count() {
                0 => None,
                1 => Some(format!("1 {what}")),
                count => Some(format!("{count} {what}s")),
            })
            .collect();
        (!gone.is_empty()).then(|| gone.join(", "))
    }
}

/// As Docker names a volume that nobody gave a name.
fn is_anonymous(volume: &str) -> bool {
    volume.len() == 64 && volume.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn by_itself() -> io::Error {
    io::Error::other(
        "nothing to do here: what you delete in Docker leaves this computer's disk by itself",
    )
}

/// What the disk takes and holds. It wakes the engine.
pub async fn disk_use<B: Backend>(engine: &Arc<Engine<B>>) -> io::Result<DiskUse> {
    if engine.disk().is_none() {
        return Err(by_itself());
    }
    // After an update the system that is asked is there only once it was started.
    engine.machine().await?;
    let engine = engine.clone();
    blocking(move || {
        let disk = engine.disk().ok_or_else(by_itself)?;
        disk.can_compact()?;
        no_copy_is_there(disk)?;
        let file = disk.file();
        let takes = file.metadata()?.len();
        let places = places(&file, takes, &hidecore_platform::drives());
        Ok(DiskUse {
            holds: disk.room()?.used,
            others: disk.others()?,
            file: file.to_string_lossy().into_owned(),
            takes,
            places,
        })
    })
    .await
}

/// Where a file of `size` bytes can be copied to: beside it, where that has room, or to the
/// drives that have the most. Not to one where everybody could read it.
fn places(file: &Path, size: u64, drives: &[Drive]) -> Vec<CopyPlace> {
    let own = own_drive(file, drives).map(|drive| drive.root.clone());
    let mut drives: Vec<_> = drives
        .iter()
        .filter(|drive| drive.is_for_large_files && drive.free >= size.saturating_add(LEFT))
        .filter(|drive| drive.keeps_rights || Some(&drive.root) == own.as_ref())
        .collect();
    drives.sort_by_key(|drive| {
        let is_own = Some(&drive.root) == own.as_ref();
        (!is_own, std::cmp::Reverse(drive.free))
    });
    let place = |drive: &Drive| {
        let beside = file.parent().filter(|_| Some(&drive.root) == own.as_ref());
        let folder = match beside {
            Some(beside) => beside.join("copy"),
            None => drive.root.join(COPY_FOLDER),
        };
        CopyPlace {
            folder: folder.to_string_lossy().into_owned(),
            is_beside: beside.is_some(),
            free: drive.free,
        }
    };
    drives.into_iter().map(place).collect()
}

/// The drive that a file is on: of those that it is below, the nearest.
fn own_drive<'a>(file: &Path, drives: &'a [Drive]) -> Option<&'a Drive> {
    let file = file.canonicalize().unwrap_or_else(|_| file.to_owned());
    let file = file.to_string_lossy().to_lowercase();
    // As Windows writes a path that it has looked up.
    let file = file.strip_prefix(r"\\?\").unwrap_or(&file);
    drives
        .iter()
        .filter(|drive| file.starts_with(&drive.root.to_string_lossy().to_lowercase()))
        .max_by_key(|drive| drive.root.as_os_str().len())
}

/// For a client that asked for it: how it goes, and what came of it. If the client leaves before
/// the engine stops nothing more happens, and from then on it goes on without the client.
pub async fn serve<B: Backend>(
    mut client: Stream,
    engine: &Arc<Engine<B>>,
    copy: Option<String>,
) -> io::Result<()> {
    let (tell, mut told) = unbounded_channel();
    let left = Arc::new(AtomicBool::new(false));
    let work = tokio::spawn({
        let (engine, left) = (engine.clone(), left.clone());
        async move {
            let done = run(&engine, copy.map(PathBuf::from), &tell, &left).await;
            match &done {
                Ok(done) => log!(
                    "the disk took {} bytes, and takes {}",
                    done.before,
                    done.after
                ),
                Err(error) => log!("giving space back: {error}"),
            }
            done
        }
    });
    let mut more = [0];
    loop {
        tokio::select! {
            progress = told.recv() => {
                let Some(progress) = progress else { break };
                let sent = send(&mut client, &ServerMessage::Progress { progress }).await;
                if sent.is_err() {
                    left.store(true, Ordering::Relaxed);
                    return sent;
                }
            },
            read = client.read(&mut more) => if !matches!(read, Ok(1..)) {
                left.store(true, Ordering::Relaxed);
                return Ok(());
            },
        }
    }
    let last = match work.await.map_err(io::Error::other)? {
        Ok(done) => ServerMessage::Compacted(done),
        Err(error) => ServerMessage::Error {
            message: error.to_string(),
        },
    };
    send(&mut client, &last).await
}

type Tell = UnboundedSender<Progress>;

/// Who asked may have left.
fn step(tell: &Tell, text: impl Into<String>) {
    let _ = tell.send(Progress::Step { text: text.into() });
}

/// Gives the space back, with a copy of the disk's file in the folder `copy` first. `left` turns
/// true when who asked is gone.
async fn run<B: Backend>(
    engine: &Arc<Engine<B>>,
    copy: Option<PathBuf>,
    tell: &Tell,
    left: &Arc<AtomicBool>,
) -> io::Result<Compacted> {
    if engine.disk().is_none() {
        return Err(by_itself());
    }
    let _alone = engine
        .compacting
        .try_lock()
        .map_err(|_| io::Error::other("hideCore is giving space back already"))?;
    step(tell, LOOKING);
    engine.machine().await?;
    blocking({
        let (engine, copy) = (engine.clone(), copy.clone());
        move || is_possible(engine.disk().ok_or_else(by_itself)?, copy.as_deref())
    })
    .await?;
    step(tell, TELLING);
    let room = blocking({
        let (engine, tell, left) = (engine.clone(), tell.clone(), left.clone());
        move || trim(engine.disk().ok_or_else(by_itself)?, &tell, &left)
    })
    .await?;
    let mut before = look(engine).await?;
    before.errors = room.errors.unwrap_or(0);
    if left.load(Ordering::Relaxed) {
        return Err(nobody());
    }
    step(tell, STOPPING);
    let worked = engine
        .stand_aside(COMPACTING, |backend| {
            let disk = backend.disk().ok_or_else(by_itself)?;
            work(disk, copy.as_deref(), &before, tell)
        })
        .await?;
    if worked.is_ok() && engine.is_ending() {
        // The next daemon does the rest: see `resume`.
        let mut ends =
            "the space is given back, and hideCore stops now, as it was told to".to_owned();
        if copy.is_some() {
            ends += ". When it starts again, it looks whether all is there, and only then deletes \
                     the copy";
        }
        return Err(io::Error::other(ends));
    }
    // Also after a failure: the disk is as it was, or WSL's to answer for.
    step(tell, STARTING);
    let safe = |error: io::Error| match engine.disk().map(Disk::copied) {
        Some(Ok(Some(copied))) if copied.stage != Stage::Copying => {
            io::Error::other(format!("{error}. {}", copied.stays()))
        }
        _ => error,
    };
    let started = engine.machine().await.map(drop);
    let started =
        started.map_err(|error| io::Error::other(format!("hideCore does not start: {error}")));
    let done = match (worked, started) {
        (Ok(done), Ok(())) => done,
        (Err(error), Ok(())) | (Ok(_), Err(error)) => return Err(safe(error)),
        (Err(first), Err(then)) => {
            return Err(safe(io::Error::other(format!("{first}. And {then}"))));
        }
    };
    step(tell, CHECKING);
    settle(engine, &before).await.map_err(safe)?;
    Ok(done)
}

/// Fails if a copy is written down that is still there: it may be the only good one.
fn no_copy_is_there(disk: &dyn Disk) -> io::Result<()> {
    let copied = disk.copied().map_err(|error| {
        let aside = disk.put_note_aside();
        io::Error::other(match aside {
            Ok(aside) => format!(
                "{error}. This is said once: the note is {} now",
                aside.display()
            ),
            Err(not) => format!("{error}. The note is to be deleted too ({not})"),
        })
    })?;
    let Some(copied) = copied else { return Ok(()) };
    if copied.file.exists() {
        return Err(io::Error::other(format!(
            "space was given back at an earlier time, and it is not sure that all went well. {}, \
             and try again",
            copied.stays()
        )));
    }
    // The user deleted it.
    disk.forget(&copied)
}

/// What would fail later fails while everything still runs.
fn is_possible(disk: &dyn Disk, copy: Option<&Path>) -> io::Result<()> {
    disk.can_compact()?;
    no_copy_is_there(disk)?;
    let file = disk.file();
    let size = file.metadata()?.len();
    let drives = hidecore_platform::drives();
    if let Some(own) = own_drive(&file, &drives)
        && own.free < LEFT
    {
        return Err(io::Error::other(format!(
            "{} has only {} MB free. Make some room there first: nothing is to run out of it \
             meanwhile",
            own.root.display(),
            own.free / 1_000_000
        )));
    }
    let Some(copy) = copy else { return Ok(()) };
    match own_drive(copy, &drives) {
        Some(drive) if drive.free < size.saturating_add(LEFT) => Err(io::Error::other(format!(
            "{} has no room for a copy of hideCore's disk",
            drive.root.display()
        ))),
        _ => Ok(()),
    }
}

fn nobody() -> io::Error {
    io::Error::other("who asked for it left before hideCore stopped, so nothing was changed")
}

/// Has the disk told what is free. WSL does that too before it compacts, but other distributions
/// wait meanwhile, and on a large disk it can take minutes: what was told already is quick.
fn trim(disk: &dyn Disk, tell: &Tell, left: &AtomicBool) -> io::Result<Room> {
    let began = Instant::now();
    let room = disk.trim(&mut |done, total| {
        let text = String::new();
        let _ = tell.send(Progress::Doing { text, done, total });
        !left.load(Ordering::Relaxed)
    })?;
    let room = room.ok_or_else(nobody)?;
    log!(
        "the disk holds {} bytes; {} were told to be free in {} ms",
        room.used,
        room.trimmed.unwrap_or(0),
        began.elapsed().as_millis()
    );
    Ok(room)
}

/// All that is done while the engine is not there.
fn work(disk: &dyn Disk, copy: Option<&Path>, kept: &Kept, tell: &Tell) -> io::Result<Compacted> {
    let before = disk.file().metadata()?.len();
    let mut copy_of = None;
    if let Some(folder) = copy {
        step(tell, format!("{COPYING} to {}", folder.display()));
        let failed = |error: io::Error| {
            io::Error::other(format!(
                "copying hideCore's disk to {}: {error}. The disk is as it was",
                folder.display()
            ))
        };
        let mut copied = disk.new_copy(folder, kept).map_err(failed)?;
        let done = same_copy(disk, &mut copied, tell).and_then(|()| {
            copied.stage = Stage::Whole;
            disk.note(&copied)
        });
        if let Err(error) = done {
            if let Err(error) = disk.forget(&copied) {
                log!("{}: {error}", copied.file.display());
            }
            return Err(failed(error));
        }
        copy_of = Some(copied);
    }
    step(tell, GIVING);
    disk.compact()?;
    if let Some(copied) = &mut copy_of {
        copied.stage = Stage::Compacted;
        // Without this a daemon that ends now leaves a copy that the user is to delete.
        if let Err(error) = disk.note(copied) {
            log!("the note of the copy: {error}");
        }
    }
    Ok(Compacted {
        before,
        after: disk.file().metadata()?.len(),
    })
}

/// Copies the disk's file, and compares until nothing differs any more: what the engine ran in
/// may write for some seconds after it was ended.
fn same_copy(disk: &dyn Disk, copied: &mut Copied, tell: &Tell) -> io::Result<()> {
    let bytes = &mut |done, total| {
        let _ = tell.send(Progress::Bytes { done, total });
    };
    let ended = Instant::now();
    disk.copy(copied, bytes)?;
    for _ in 0..COMPARES {
        std::thread::sleep(SETTLES.saturating_sub(ended.elapsed()));
        step(tell, COMPARING);
        match disk.compare(copied, bytes)? {
            0 => return Ok(()),
            differ => log!("{differ} pieces of the copy differed, and were copied again"),
        }
    }
    Err(io::Error::other(
        "something goes on writing to the disk, though hideCore has stopped",
    ))
}

/// Deletes the copy if everything of `before` is there, and whole as far as the file system knows
/// without reading what is in the files.
async fn settle<B: Backend>(engine: &Arc<Engine<B>>, before: &Kept) -> io::Result<()> {
    let now = look(engine).await?;
    if let Some(missing) = before.missing(&now) {
        return Err(io::Error::other(format!(
            "hideCore runs, but not all that was there before still is: {missing} missing"
        )));
    }
    let (engine, errors) = (engine.clone(), before.errors);
    blocking(move || {
        let disk = engine.disk().ok_or_else(by_itself)?;
        let began = Instant::now();
        let room = disk.look()?;
        log!(
            "looked at every file in {} ms: {:?} damaged, {:?} errors, {errors} before",
            began.elapsed().as_millis(),
            room.damaged,
            room.errors
        );
        if room.damaged.is_some_and(|damaged| damaged > 0)
            || room.errors.is_some_and(|now| now > errors)
        {
            return Err(io::Error::other(
                "hideCore runs, and has the names of all that was there before, but there are \
                 errors in its disk",
            ));
        }
        match disk.copied()? {
            Some(copied) => disk.forget(&copied),
            None => Ok(()),
        }
    })
    .await
}

/// What a daemon that ended in the middle of it left: half a copy goes, and a whole one once
/// everything is there, if WSL had said that it worked. If not, only the user can tell.
pub async fn resume<B: Backend>(engine: Arc<Engine<B>>) {
    let copied = blocking({
        let engine = engine.clone();
        move || {
            let Some(disk) = engine.disk() else {
                return Ok(None);
            };
            match disk.copied()? {
                Some(copied) if copied.stage == Stage::Copying || !copied.file.exists() => {
                    disk.forget(&copied).map(|()| None)
                }
                copied => Ok(copied),
            }
        }
    });
    let settled = match copied.await {
        Ok(Some(copied)) if copied.stage == Stage::Whole => Err(io::Error::other(format!(
            "hideCore ended before it knew whether all went well. {}",
            copied.stays()
        ))),
        Ok(Some(copied)) => settle(&engine, &copied.before)
            .await
            .map_err(|error| io::Error::other(format!("{error}. {}", copied.stays()))),
        Ok(None) => return,
        Err(error) => Err(error),
    };
    if let Err(error) = settled {
        log!("the copy of the disk: {error}");
    }
}

async fn look<B: Backend>(engine: &Arc<Engine<B>>) -> io::Result<Kept> {
    let look = engine.kept.get().cloned();
    let look = look.ok_or_else(|| io::Error::other("nobody can tell what Docker has"))?;
    let mut kept = blocking(move || look()).await?;
    kept.machines = tokio::time::timeout(ANSWER, machines(engine))
        .await
        .map_err(|_| io::Error::other("the engine does not say which machines there are"))??;
    Ok(kept)
}

/// By the agent's own word: what the daemon has written down may be from before the engine started,
/// or nothing yet.
async fn machines<B: Backend>(engine: &Arc<Engine<B>>) -> io::Result<BTreeSet<String>> {
    let mut agent = Agent::greet(engine.connect(AGENT_PORT).await?).await?;
    agent.send(&HostMessage::Subscribe).await?;
    match agent.next().await? {
        AgentMessage::Containers { machines, .. } => {
            Ok(machines.into_iter().map(|machine| machine.name).collect())
        }
        other => Err(io::Error::other(format!("unexpected {other:?}"))),
    }
}

async fn blocking<R: Send + 'static>(
    work: impl FnOnce() -> io::Result<R> + Send + 'static,
) -> io::Result<R> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Mutex;

    use hidecore_core::model::EngineState;

    /// What the disk's file is called here.
    const FILE: &str = "disk";

    use super::*;
    use crate::engine::Waits;
    use crate::engine::tests::{FakeBackend, FakeMachine, a_machine};

    /// An engine with a disk in a folder of its own.
    struct WithDisk {
        engine: Arc<FakeBackend>,
        room: tempfile::TempDir,
        copied: Mutex<Option<Copied>>,
        /// Whether what is written down of it is no longer to be read.
        unreadable: Mutex<bool>,
        /// What was done, in order.
        done: Mutex<Vec<&'static str>>,
        /// How much is damaged at the end, and how many errors more there are.
        wrong: Mutex<(u64, u64)>,
        /// What happens while it is compacted.
        meanwhile: Mutex<Option<Box<dyn Fn() + Send>>>,
        /// The step that fails.
        fails: &'static str,
        /// How often something was still written after the copy.
        late: Mutex<usize>,
    }

    impl WithDisk {
        fn does(&self, what: &'static str) -> io::Result<()> {
            self.done.lock().unwrap().push(what);
            if self.fails == what {
                return Err(io::Error::other(format!("no {what} today")));
            }
            Ok(())
        }
    }

    impl Backend for Arc<WithDisk> {
        type Machine = FakeMachine;

        fn boot(&self, waits: &Waits, ends: &AtomicBool) -> io::Result<FakeMachine> {
            self.does("boot")?;
            self.engine.boot(waits, ends)
        }

        fn disk(&self) -> Option<&dyn Disk> {
            Some(self)
        }
    }

    impl Disk for Arc<WithDisk> {
        fn file(&self) -> PathBuf {
            self.room.path().join(FILE)
        }

        fn can_compact(&self) -> io::Result<()> {
            Ok(())
        }

        fn room(&self) -> io::Result<Room> {
            Ok(Room {
                used: 4,
                errors: Some(2),
                ..Room::default()
            })
        }

        fn look(&self) -> io::Result<Room> {
            self.does("look")?;
            let (damaged, more) = *self.wrong.lock().unwrap();
            Ok(Room {
                damaged: Some(damaged),
                errors: Some(2 + more),
                ..self.room()?
            })
        }

        fn trim(&self, tell: &mut dyn FnMut(u64, u64) -> bool) -> io::Result<Option<Room>> {
            self.does("trim")?;
            Ok(if tell(1, 2) { Some(self.room()?) } else { None })
        }

        fn others(&self) -> io::Result<Vec<String>> {
            Ok(vec!["Ubuntu".into()])
        }

        fn new_copy(&self, folder: &Path, before: &Kept) -> io::Result<Copied> {
            fs::create_dir_all(folder)?;
            let copied = noted(folder.join(FILE), Stage::Copying, before.clone());
            self.note(&copied)?;
            Ok(copied)
        }

        fn copy(&self, to: &mut Copied, tell: &mut dyn FnMut(u64, u64)) -> io::Result<()> {
            // As far as it came.
            fs::copy(self.file(), &to.file)?;
            tell(5, 10);
            self.does("copy")
        }

        fn compare(&self, copy: &Copied, _: &mut dyn FnMut(u64, u64)) -> io::Result<usize> {
            self.does("compare")?;
            let mut late = self.late.lock().unwrap();
            if *late == 0 {
                return Ok(0);
            }
            *late -= 1;
            fs::copy(self.file(), &copy.file)?;
            Ok(1)
        }

        fn compact(&self) -> io::Result<()> {
            self.does("compact")?;
            if let Some(meanwhile) = &*self.meanwhile.lock().unwrap() {
                meanwhile();
            }
            fs::write(self.file(), "0123")
        }

        fn copied(&self) -> io::Result<Option<Copied>> {
            if *self.unreadable.lock().unwrap() {
                return Err(io::Error::other("look there"));
            }
            Ok(self.copied.lock().unwrap().clone())
        }

        fn put_note_aside(&self) -> io::Result<PathBuf> {
            *self.unreadable.lock().unwrap() = false;
            Ok("aside".into())
        }

        fn note(&self, copied: &Copied) -> io::Result<()> {
            *self.copied.lock().unwrap() = Some(copied.clone());
            Ok(())
        }

        fn forget(&self, copied: &Copied) -> io::Result<()> {
            *self.copied.lock().unwrap() = None;
            match fs::remove_file(&copied.file) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            }
        }
    }

    fn noted(file: PathBuf, stage: Stage, before: Kept) -> Copied {
        Copied {
            file,
            identity: (0, [0, 0]),
            made_folder: false,
            stage,
            before,
        }
    }

    fn kept(images: &[&str]) -> Kept {
        Kept {
            images: images.iter().map(|&image| image.into()).collect(),
            errors: 2,
            ..Kept::default()
        }
    }

    /// `answers` is what Docker has each time it is asked, and from then on.
    fn engine(
        fails: &'static str,
        answers: Vec<Kept>,
    ) -> (Arc<WithDisk>, Arc<Engine<Arc<WithDisk>>>) {
        let backend = Arc::new(WithDisk {
            engine: Arc::default(),
            room: tempfile::tempdir().unwrap(),
            copied: Mutex::default(),
            unreadable: Mutex::default(),
            done: Mutex::default(),
            wrong: Mutex::default(),
            meanwhile: Mutex::default(),
            fails,
            late: Mutex::new(1),
        });
        fs::write(backend.file(), "0123456789").unwrap();
        let engine = Engine::new(backend.clone());
        let answers = Mutex::new(answers);
        let look = move || {
            let mut answers = answers.lock().unwrap();
            Ok(match answers.len() {
                1 => answers[0].clone(),
                _ => answers.remove(0),
            })
        };
        assert!(engine.kept.set(Arc::new(look)).is_ok());
        (backend, engine)
    }

    async fn compact(
        backend: &WithDisk,
        engine: &Arc<Engine<Arc<WithDisk>>>,
        copies: bool,
    ) -> Result<Compacted, String> {
        let (tell, _told) = unbounded_channel();
        let copy = copies.then(|| backend.room.path().join("copy"));
        let done = run(engine, copy, &tell, &Arc::default()).await;
        done.map_err(|error| error.to_string())
    }

    fn copy_of(backend: &WithDisk) -> bool {
        backend.room.path().join("copy").join(FILE).exists()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn it_stops_copies_compacts_and_comes_back() {
        let (backend, engine) = engine("", vec![kept(&["one"])]);
        let done = compact(&backend, &engine, true).await.unwrap();
        assert_eq!((done.before, done.after), (10, 4));
        let did = backend.done.lock().unwrap().clone();
        let compares = ["compare", "compare"];
        assert_eq!(did[..3], ["boot", "trim", "copy"]);
        assert_eq!(did[3..5], compares);
        assert_eq!(did[5..], ["compact", "boot", "look"]);
        assert_eq!(engine.status().state, EngineState::Running);
        assert!(!engine.status().compacting);
        assert!(!copy_of(&backend));
        assert_eq!(backend.copied().unwrap(), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_copy_leaves_the_disk_alone() {
        let (backend, engine) = engine("copy", vec![kept(&["one"])]);
        let why = compact(&backend, &engine, true).await.unwrap_err();
        assert!(
            why.contains("no copy today. The disk is as it was"),
            "{why}"
        );
        let did = backend.done.lock().unwrap().clone();
        assert_eq!(did, ["boot", "trim", "copy", "boot"]);
        assert!(!copy_of(&backend));
        assert_eq!(engine.status().state, EngineState::Running);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn who_leaves_before_it_stops_has_changed_nothing() {
        let (backend, engine) = engine("", vec![kept(&["one"])]);
        let (tell, _told) = unbounded_channel();
        let left = Arc::new(AtomicBool::new(true));
        let done = run(&engine, None, &tell, &left).await;
        let why = done.unwrap_err().to_string();
        assert!(why.contains("nothing was changed"), "{why}");
        // Not stopped, either: it would have booted again.
        assert_eq!(*backend.done.lock().unwrap(), ["boot", "trim"]);
        assert_eq!(engine.status().state, EngineState::Running);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_trim_stops_nothing() {
        let (backend, engine) = engine("trim", vec![kept(&["one"])]);
        let why = compact(&backend, &engine, true).await.unwrap_err();
        assert_eq!(why, "no trim today");
        assert_eq!(*backend.done.lock().unwrap(), ["boot", "trim"]);
        assert_eq!(engine.status().state, EngineState::Running);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_disk_that_goes_on_changing_is_not_compacted() {
        let (backend, engine) = engine("", vec![kept(&["one"])]);
        *backend.late.lock().unwrap() = usize::MAX;
        let why = compact(&backend, &engine, true).await.unwrap_err();
        assert!(why.contains("goes on writing"), "{why}");
        assert!(!backend.done.lock().unwrap().contains(&"compact"));
        assert!(!copy_of(&backend));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_compaction_is_said_and_the_copy_stays_though_all_is_there() {
        let (backend, engine) = engine("compact", vec![kept(&["one"])]);
        let why = compact(&backend, &engine, true).await.unwrap_err();
        assert!(why.starts_with("no compact today. The disk as"), "{why}");
        assert!(why.ends_with("delete that file"), "{why}");
        assert!(copy_of(&backend));
        assert_eq!(engine.status().state, EngineState::Running);
        // Nor at the next start.
        resume(engine.clone()).await;
        assert!(copy_of(&backend));
        // Without a copy there is nothing to say of one.
        let (backend, engine) = super::tests::engine("compact", vec![kept(&["one"])]);
        let why = compact(&backend, &engine, false).await.unwrap_err();
        assert_eq!(why, "no compact today");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_copy_stays_when_the_file_system_finds_errors() {
        for wrong in [(1, 0), (0, 1)] {
            let (backend, engine) = engine("", vec![kept(&["one"])]);
            *backend.wrong.lock().unwrap() = wrong;
            let why = compact(&backend, &engine, true).await.unwrap_err();
            assert!(why.contains("errors in its disk. The disk as"), "{why}");
            assert!(copy_of(&backend));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn machines_are_known_as_soon_as_the_engine_has_started() {
        let (backend, engine) = engine("", vec![kept(&["one"])]);
        *backend.engine.machines.lock().unwrap() = vec![a_machine(false)];
        // As in a daemon that has just begun: nothing was written down yet.
        assert!(engine.machines().borrow().is_empty());
        let before = look(&engine).await.unwrap();
        assert_eq!(before.machines, ["ubuntu".to_owned()].into());
        backend.engine.machines.lock().unwrap().clear();
        let why = settle(&engine, &before).await.unwrap_err().to_string();
        assert!(why.contains("1 machine missing"), "{why}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_copy_stays_when_something_is_missing() {
        let answers = vec![kept(&["one", "two", "three"]), kept(&["one", "new"])];
        let (backend, engine) = engine("", answers);
        let why = compact(&backend, &engine, true).await.unwrap_err();
        assert!(why.contains("2 images missing"), "{why}");
        assert!(why.contains("as it was before is"), "{why}");
        assert!(copy_of(&backend));
        // Not a second time over the only good one.
        let why = compact(&backend, &engine, true).await.unwrap_err();
        assert!(why.contains("at an earlier time"), "{why}");
        assert!(copy_of(&backend));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_note_that_cannot_be_read_is_said_once() {
        let (backend, engine) = engine("", vec![kept(&["one"])]);
        *backend.unreadable.lock().unwrap() = true;
        // Not used up where nobody but the log hears it.
        resume(engine.clone()).await;
        let why = compact(&backend, &engine, true).await.unwrap_err();
        assert!(why.starts_with("look there. This is said once"), "{why}");
        assert!(!backend.done.lock().unwrap().contains(&"trim"));
        compact(&backend, &engine, true).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn nobody_starts_the_engine_meanwhile() {
        let (_, engine) = engine("", vec![kept(&[])]);
        engine.machine().await.unwrap();
        let (begun, begins) = std::sync::mpsc::channel();
        let (go_on, waits) = std::sync::mpsc::channel::<()>();
        let work = tokio::spawn({
            let engine = engine.clone();
            async move {
                let work = move |_: &_| {
                    begun.send(()).unwrap();
                    waits.recv().unwrap();
                };
                engine.stand_aside(COMPACTING, work).await
            }
        });
        tokio::task::block_in_place(|| begins.recv()).unwrap();
        let why = engine.machine().await.err().unwrap();
        assert_eq!(why.to_string(), COMPACTING);
        let status = engine.status();
        assert!(status.compacting && status.state == EngineState::Stopped);
        // Nor does anybody end it, or have it stay away.
        for refused in [engine.may_end(), engine.put_to_sleep().await] {
            assert_eq!(refused.unwrap_err().to_string(), disk::STAYS);
        }
        go_on.send(()).unwrap();
        work.await.unwrap().unwrap();
        engine.machine().await.unwrap();
        engine.may_end().unwrap();
        // From then on it does not begin.
        let begun = engine.stand_aside(COMPACTING, |_| ()).await;
        assert_eq!(begun.unwrap_err().to_string(), "hideCore is stopping");
        assert!(!engine.status().compacting);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_daemon_that_ends_leaves_the_rest_to_the_next() {
        for copies in [true, false] {
            ends_in_the_middle(copies).await;
        }
    }

    async fn ends_in_the_middle(copies: bool) {
        let (backend, engine) = engine("", vec![kept(&["one"])]);
        let ends = engine.clone();
        let runtime = tokio::runtime::Handle::current();
        *backend.meanwhile.lock().unwrap() = Some(Box::new(move || {
            let end = ends.clone();
            runtime.spawn(async move { end.end().await });
            while !ends.is_ending() {
                std::thread::yield_now();
            }
        }));
        let why = compact(&backend, &engine, copies).await.unwrap_err();
        assert!(why.contains("hideCore stops now"), "{why}");
        assert_eq!(why.contains("the copy"), copies, "{why}");
        assert_eq!(copy_of(&backend), copies);
        let noted = backend.copied().unwrap().map(|noted| noted.stage);
        assert_eq!(noted, copies.then_some(Stage::Compacted));
    }

    /// As when the system tells it to, which asks nobody.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_daemon_that_has_to_end_waits_for_the_disk() {
        let (_, engine) = engine("", vec![kept(&[])]);
        let (begun, begins) = std::sync::mpsc::channel();
        let (go_on, waits) = std::sync::mpsc::channel::<()>();
        let work = tokio::spawn({
            let engine = engine.clone();
            async move {
                let work = move |_: &_| {
                    begun.send(()).unwrap();
                    waits.recv().unwrap();
                };
                engine.stand_aside(COMPACTING, work).await
            }
        });
        tokio::task::block_in_place(|| begins.recv()).unwrap();
        let mut end = tokio::spawn({
            let engine = engine.clone();
            async move { engine.end().await }
        });
        let early = tokio::time::timeout(Duration::from_millis(100), &mut end).await;
        assert!(early.is_err(), "it did not wait");
        go_on.send(()).unwrap();
        work.await.unwrap().unwrap();
        end.await.unwrap().unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_a_daemon_that_ended_left() {
        for (stage, has, stays) in [
            (Stage::Copying, kept(&[]), false),
            (Stage::Compacted, kept(&["one"]), false),
            (Stage::Compacted, kept(&[]), true),
            // Names say nothing of a disk that nobody knows how it was left.
            (Stage::Whole, kept(&["one"]), true),
        ] {
            let (backend, engine) = engine("", vec![has]);
            let file = backend.room.path().join("copy");
            fs::write(&file, "").unwrap();
            backend
                .note(&noted(file.clone(), stage, kept(&["one"])))
                .unwrap();
            resume(engine).await;
            assert_eq!((file.exists(), stage), (stays, stage));
        }
    }

    #[test]
    fn where_a_copy_has_room() {
        let drive = |root: &str, free, is_for_large_files| Drive {
            root: root.into(),
            free,
            is_for_large_files,
            keeps_rights: true,
        };
        let file = Path::new("/c/data/disk");
        let folders = |drives: &[Drive]| {
            places(file, 10_000_000_000, drives)
                .into_iter()
                .map(|place| place.folder.replace('\\', "/"))
                .collect::<Vec<_>>()
        };
        let (much, little) = (90_000_000_000, 14_000_000_000);
        let [c, d, e] = ["/c", "/d", "/e"].map(|root| drive(root, much, true));
        let more = drive("/f", much + 1, true);
        assert_eq!(
            folders(&[d.clone(), more, c]),
            ["/c/data/copy", "/f/hideCore copy", "/d/hideCore copy"]
        );
        let full = drive("/c", little, true);
        assert_eq!(folders(&[full.clone(), e]), ["/e/hideCore copy"]);
        assert!(folders(&[full.clone(), drive("/g", much, false)]).is_empty());
        // As exFAT is.
        let open = Drive {
            keeps_rights: false,
            ..drive("/h", much, true)
        };
        assert!(folders(&[full, open]).is_empty());
        let all = places(file, 1, &[drive("/c", much, true), drive("/d", much, true)]);
        assert_eq!([all[0].is_beside, all[1].is_beside], [true, false]);
    }

    #[test]
    fn what_is_missing() {
        let before = Kept {
            containers: ["a".into()].into(),
            ..kept(&["one", "two"])
        };
        assert_eq!(before.missing(&before), None);
        let missing = before.missing(&kept(&["three"]));
        assert_eq!(missing.as_deref(), Some("1 container, 2 images"));
        assert_eq!(kept(&[]).missing(&before), None);
        assert!(is_anonymous(&"0a".repeat(32)) && !is_anonymous("data"));
    }
}
