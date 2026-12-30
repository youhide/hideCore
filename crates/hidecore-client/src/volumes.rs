//! Volumes made, duplicated, written to a tar file and made from one. The guest's agent does
//! it ([`tape`](crate::tape)), so owners, attributes and holes stay as they are, and nothing
//! has to be downloaded for it.
//!
//! What is written is always new: no volume that is there is written to, and one that is
//! being filled is there only once it is whole.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

pub use hidecore_core::volumes::{NAMES, is_name};
use hidecore_core::volumes::{NewVolume, PIECE};
use serde_json::{Value, json};

use crate::answer::COUNT;
use crate::carry::{self, CHANGED, Definition, Helper, remove_container};
use crate::control::Client;
use crate::docker::{Engine, Payload, text};
use crate::model::{Container, ContainerState, array};
use crate::show::Size;
use crate::tape::Tape;
use crate::unfinished::Unfinished;
use crate::volume_snapshots;
use crate::work::{Part, Worker};

/// On a container that reads; its value is the volume's name.
const LABEL: &str = "io.github.youhide.hidecore.volume";

/// Between two words about how much was written, where nobody knows how much it will be.
const TELL: Duration = Duration::from_millis(500);

/// What to do about running containers that write to a volume while it is read. A copy of
/// files that change may be of no single moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Care {
    /// There are none, as far as the user was told: with some, it is not begun.
    Unused,
    /// The user takes the copy as it comes.
    AsIs,
    /// They stand still meanwhile.
    Pause,
    /// They are stopped, and started again after it.
    Stop,
}

/// Whether a container may write to its volumes now. One that is paused does not.
pub fn may_write(container: &Container) -> bool {
    matches!(
        container.state,
        ContainerState::Running | ContainerState::Restarting
    )
}

/// A name for a copy of `name` that none of `taken` has.
pub fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let copy = format!("{name}-copy");
    if !taken(&copy) {
        return copy;
    }
    let mut numbered = (2..).map(|number| format!("{copy}-{number}"));
    numbered
        .find(|name| !taken(name))
        .expect("there is always one more")
}

/// Makes an empty volume, and returns its name. Docker answers the same for one that is
/// there already, so it is looked for first.
pub fn create(engine: &Engine, name: &str) -> io::Result<String> {
    check_new(engine, name)?;
    let made = engine.post(
        "/volumes/create",
        &[],
        Payload::Json(&json!({ "Name": name })),
    )?;
    Ok(text(&made["Name"]))
}

/// Copies all that is in the volume `from` into a new one, `to`. `control` is where the daemon
/// in front of `engine` listens.
pub fn duplicate(
    engine: &Engine,
    control: &Path,
    from: &str,
    to: &str,
    care: Care,
    worker: &Worker,
) -> io::Result<()> {
    check_new(engine, to)?;
    let source = Source::find(engine, from, worker)?;
    let new = NewVolume {
        name: to.to_owned(),
        labels: labels_of_copy(&source.definition.labels),
    };
    let size = size(engine, control, from)?;
    let (copied, left) = quietly(engine, from, care, worker, || {
        worker.step(format!("Copying {from}"));
        let mut progress = Progress::new(worker, size);
        if source.helper.is_some() {
            return fill(control, new, false, worker, |input| {
                source.read(engine, control, false, care, worker, |bytes| {
                    input.write_all(bytes)?;
                    progress.add(bytes.len())
                })
            });
        }
        let tape = Tape::duplicate(control, from, new, care == Care::AsIs)?;
        worker.hold(tape.stopper()?)?;
        let changed = tape.follow(|_| Ok(()), |bytes| progress.at(bytes))?;
        say_changed(changed, care, worker)
    });
    source.done(engine);
    settle(copied, left)?;
    worker.say(format!("{to} has all that is in {from}"));
    Ok(())
}

/// Writes all that is in a volume to a tar file, which `gzip` compresses. The file has its
/// name only once it is whole.
pub fn export(
    engine: &Engine,
    control: &Path,
    name: &str,
    to: &Path,
    gzip: bool,
    care: Care,
    worker: &Worker,
) -> io::Result<()> {
    let source = Source::find(engine, name, worker)?;
    let size = if gzip {
        None
    } else {
        size(engine, control, name)?
    };
    // What is in a volume was for its containers only.
    let mut file = Unfinished::private(to)?;
    let (copied, left) = quietly(engine, name, care, worker, || {
        worker.step(format!("Reading {name}"));
        let mut progress = Progress::new(worker, size);
        source.read(engine, control, gzip, care, worker, |bytes| {
            file.write(bytes)?;
            progress.add(bytes.len())
        })
    });
    source.done(engine);
    // The containers go on by now.
    settle(copied.and_then(|()| file.finish()), left)?;
    worker.say(format!("Saved {}", to.display()));
    Ok(())
}

/// Makes a volume with all that is in a tar file, plain or compressed with gzip.
pub fn import(
    engine: &Engine,
    control: &Path,
    from: &Path,
    name: &str,
    worker: &Worker,
) -> io::Result<()> {
    check_new(engine, name)?;
    let (mut file, total, gzip) = open_tar(from)?;
    let new = NewVolume {
        name: name.to_owned(),
        ..NewVolume::default()
    };
    worker.step(format!("Filling {name}"));
    let mut progress = Progress::new(worker, Some(total));
    fill(control, new, gzip, worker, |input| {
        let mut buffer = vec![0; PIECE];
        loop {
            let read = match file.read(&mut buffer) {
                Ok(0) => return Ok(()),
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            input.write_all(&buffer[..read])?;
            progress.add(read)?;
        }
    })?;
    worker.say(format!("{name} has all that is in {}", from.display()));
    Ok(())
}

/// Makes a volume, filled with the tar that `feed` sends. If that fails, there is none.
fn fill(
    control: &Path,
    new: NewVolume,
    gzip: bool,
    worker: &Worker,
    feed: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    let tape = Tape::make(control, new, gzip)?;
    worker.hold(tape.stopper()?)?;
    tape.fill(feed)
}

fn check_new(engine: &Engine, name: &str) -> io::Result<()> {
    if !is_name(name) {
        return Err(io::Error::other(NAMES));
    }
    match engine.find(&format!("/volumes/{name}"))? {
        Some(_) => Err(already_there(name)),
        None => Ok(()),
    }
}

fn already_there(name: &str) -> io::Error {
    io::Error::other(format!("there is a volume named {name} already"))
}

fn definition(engine: &Engine, name: &str) -> io::Result<Definition> {
    let volume = engine.get(&format!("/volumes/{name}"), &[])?;
    Ok(Definition {
        name: name.to_owned(),
        driver: text(&volume["Driver"]),
        labels: volume["Labels"].clone(),
        options: volume["Options"].clone(),
    })
}

fn labels_of_copy(labels: &Value) -> HashMap<String, String> {
    hidecore_core::volumes::labels_of_copy(carry::labels(labels))
}

/// The bytes of its files, where they are known: what they take on this computer's disk, and on
/// another one what Docker says, which counts the holes of sparse files.
fn size(engine: &Engine, control: &Path, name: &str) -> io::Result<Option<u64>> {
    let here = Client::connect(control).ok().flatten();
    let now = here.and_then(|mut here| volume_snapshots::now(&mut here, name).ok());
    if let Some(now) = now.filter(|now| now.refused.is_none()) {
        return Ok(Some(now.size));
    }
    let usage = engine.get_within("/system/df", &[("type", "volume")], COUNT)?;
    let mut volumes = array(&usage["Volumes"]).iter();
    let volume = volumes.find(|volume| volume["Name"] == name);
    Ok(volume.and_then(|volume| volume["UsageData"]["Size"].as_u64()))
}

/// The running containers that can write to a volume, the newest first: those that others
/// need are often the older ones.
fn writers(engine: &Engine, volume: &str) -> io::Result<Vec<Container>> {
    let list = engine.get("/containers/json", &[])?;
    let writes = |value: &&Value| {
        let mut mounts = array(&value["Mounts"]).iter();
        mounts.any(|mount| mount["Name"] == volume && mount["RW"] != false)
    };
    let writers = array(&list).iter().filter(writes).map(Container::read);
    let mut writers: Vec<_> = writers.filter(may_write).collect();
    writers.sort_by_key(|container| std::cmp::Reverse(container.created));
    Ok(writers)
}

/// Runs `run` while the containers that write to a volume are treated as `care` says, and
/// has them go on after it, however it ended. The second is what stayed as it should not.
fn quietly(
    engine: &Engine,
    volume: &str,
    care: Care,
    worker: &Worker,
    run: impl FnOnce() -> io::Result<()>,
) -> (io::Result<()>, Vec<String>) {
    let writers = match (care, writers(engine, volume)) {
        (Care::AsIs, _) => return (run(), Vec::new()),
        (_, Err(error)) => return (Err(error), Vec::new()),
        (Care::Unused, Ok(writers)) if !writers.is_empty() => {
            let names: Vec<_> = writers.iter().map(|one| one.name.as_str()).collect();
            let error = format!("{} may write to it now", names.join(", "));
            return (Err(io::Error::other(error)), Vec::new());
        }
        (_, Ok(writers)) => writers,
    };
    if care == Care::Stop
        && let Err(error) = check_they_stay(engine, &writers)
    {
        return (Err(error), Vec::new());
    }
    let (doing, quiet, undoing, back) = match care {
        Care::Stop => ("Stopping", "stop", "Starting", "start"),
        _ => ("Pausing", "pause", "Resuming", "unpause"),
    };
    let ask = |container: &Container, what: &str| {
        let path = format!("/containers/{}/{what}", container.id);
        engine.post(&path, &[], Payload::Nothing).map(drop)
    };
    let mut quieted = Vec::new();
    let mut ready = Ok(());
    for writer in &writers {
        if worker.is_stopped() {
            ready = Err(io::ErrorKind::Interrupted.into());
            break;
        }
        worker.step(format!("{doing} {}", writer.name));
        if let Err(error) = ask(writer, quiet) {
            // It may have come to it all the same.
            let _ = ask(writer, back);
            ready = Err(io::Error::other(format!(
                "{} did not {quiet}: {error}",
                writer.name
            )));
            break;
        }
        quieted.push(writer);
    }
    let done = ready.and_then(|()| run());
    let mut left = Vec::new();
    for writer in quieted.into_iter().rev() {
        worker.step(format!("{undoing} {}", writer.name));
        if let Err(error) = ask(writer, back) {
            let problem = format!("{} could not {back} again: {error}", writer.name);
            // Also in what is shown of work that was stopped.
            worker.say(&problem);
            left.push(problem);
        }
    }
    (done, left)
}

/// A container that is deleted once it stops could not be started again.
fn check_they_stay(engine: &Engine, containers: &[Container]) -> io::Result<()> {
    for container in containers {
        let details = engine.get(&format!("/containers/{}/json", container.id), &[])?;
        if details["HostConfig"]["AutoRemove"] == true {
            return Err(io::Error::other(format!(
                "Docker deletes {} when it stops. It can be paused instead",
                container.name
            )));
        }
    }
    Ok(())
}

/// What there is to say at the end: also when all was copied, but a container still stands.
fn settle(copied: io::Result<()>, left: Vec<String>) -> io::Result<()> {
    if left.is_empty() {
        return copied;
    }
    let left = left.join("; ");
    Err(io::Error::other(match copied {
        Ok(()) => format!("everything is copied, but {left}"),
        Err(error) => format!("{error}; and {left}"),
    }))
}

/// A volume to read, and with what.
struct Source {
    definition: Definition,
    /// For one whose files the guest's agent does not see, because they are there only while
    /// a container has them, as those on another computer: a container then.
    helper: Option<Helper>,
}

impl Source {
    fn find(engine: &Engine, name: &str, worker: &Worker) -> io::Result<Self> {
        let definition = definition(engine, name)?;
        let elsewhere = definition.driver != "local" || !definition.options["device"].is_null();
        let helper = elsewhere.then(|| {
            let pulls = || worker.step("Docker downloads what copies volumes");
            Helper::fetch(engine, "Docker", pulls, || !worker.is_stopped())
        });
        Ok(Self {
            definition,
            helper: helper.transpose()?,
        })
    }

    fn done(self, engine: &Engine) {
        if let Some(helper) = self.helper {
            helper.remove(engine);
        }
    }

    /// Hands its tar to `sink`.
    fn read(
        &self,
        engine: &Engine,
        control: &Path,
        gzip: bool,
        care: Care,
        worker: &Worker,
        mut sink: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let name = self.definition.name.as_str();
        let Some(helper) = &self.helper else {
            let tape = Tape::read(control, name, gzip)?;
            worker.hold(tape.stopper()?)?;
            let changed = tape.follow(&mut sink, |_| Ok(()))?;
            return say_changed(changed, care, worker);
        };
        let marks = [(LABEL, name)];
        let reader = carry::create_container(engine, helper, &self.definition, gzip, &marks)?;
        let ended = carry::drain(engine, &reader, sink);
        // It removes itself when it ends well.
        let _ = remove_container(engine, &reader);
        match ended? {
            (0, _) => Ok(()),
            (CHANGED, errors) => say_changed(Some(errors.to_string()), care, worker),
            (code, errors) => Err(io::Error::other(format!(
                "reading it failed ({code}): {errors}"
            ))),
        }
    }
}

/// What to do about files that changed while they were read.
fn say_changed(changed: Option<String>, care: Care, worker: &Worker) -> io::Result<()> {
    let Some(changed) = changed else {
        return Ok(());
    };
    if care != Care::AsIs {
        return Err(io::Error::other(format!(
            "its files changed during the copy: {changed}"
        )));
    }
    for line in changed.lines() {
        worker.say(line);
    }
    Ok(())
}

/// Opens a file to make a volume from, with its size and whether it is compressed, which
/// its name may not say.
fn open_tar(path: &Path) -> io::Result<(File, u64, bool)> {
    const OTHERS: [(&[u8], &str); 4] = [
        (b"BZh", "bzip2"),
        (b"\xfd7zXZ\0", "xz"),
        (b"\x28\xb5\x2f\xfd", "zstd"),
        (b"PK\x03\x04", "zip"),
    ];
    let about = |error: io::Error| io::Error::other(format!("{}: {error}", path.display()));
    let about_it = |what: &str| about(io::Error::other(what.to_owned()));
    // Opening something else, such as a pipe, may wait for ever.
    let kind = fs::metadata(path).map_err(about)?;
    if !kind.is_file() {
        return Err(about_it("it is no file"));
    }
    if kind.len() == 0 {
        return Err(about_it("it is empty"));
    }
    let mut start = Vec::new();
    let file = File::open(path).map_err(about)?;
    file.take(8).read_to_end(&mut start).map_err(about)?;
    if let Some((_, name)) = OTHERS.iter().find(|(magic, _)| start.starts_with(magic)) {
        let error = format!("it is packed with {name}. A .tar or a .tar.gz can be read");
        return Err(about_it(&error));
    }
    let file = File::open(path).map_err(about)?;
    Ok((file, kind.len(), start.starts_with(b"\x1f\x8b")))
}

/// Counts the bytes of a copy, tells of them, and ends it once it was stopped.
struct Progress<'a> {
    worker: &'a Worker,
    done: u64,
    total: Option<u64>,
    told: Instant,
}

impl<'a> Progress<'a> {
    fn new(worker: &'a Worker, total: Option<u64>) -> Self {
        Self {
            worker,
            done: 0,
            total: total.filter(|total| *total > 0),
            told: Instant::now(),
        }
    }

    fn add(&mut self, bytes: usize) -> io::Result<()> {
        self.at(self.done + bytes as u64)
    }

    fn at(&mut self, bytes: u64) -> io::Result<()> {
        if self.worker.is_stopped() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.done = bytes;
        if let Some(total) = self.total {
            // A tar is a little larger than what is in it.
            let done = self.done.min(total);
            self.worker.part(Part::Bytes { done, total });
        } else if self.told.elapsed() >= TELL {
            self.told = Instant::now();
            self.worker.step(format!("{} written", Size(self.done)));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_has_a_name_of_its_own() {
        assert_eq!(free_name("data", |_| false), "data-copy");
        let taken = ["data-copy", "data-copy-2"];
        assert_eq!(
            free_name("data", |name| taken.contains(&name)),
            "data-copy-3"
        );
    }

    #[test]
    fn a_copy_belongs_to_no_project() {
        let labels = json!({
            "com.docker.compose.project": "shop",
            "com.docker.compose.volume": "db",
            "com.docker.volume.anonymous": "",
            "owner": "me",
        });
        let owner = ("owner".to_owned(), "me".to_owned());
        assert_eq!(labels_of_copy(&labels), HashMap::from([owner]));
        assert!(labels_of_copy(&Value::Null).is_empty());
    }

    #[test]
    fn what_a_file_is_packed_with() {
        let folder = tempfile::tempdir().unwrap();
        let file = |bytes: &[u8]| {
            let path = folder.path().join("it");
            fs::write(&path, bytes).unwrap();
            open_tar(&path).map(|(_, size, gzip)| (size, gzip))
        };
        assert_eq!(file(b"./\0\0").unwrap(), (4, false));
        assert_eq!(file(b"\x1f\x8b\x08").unwrap(), (3, true));
        let error = file(b"\xfd7zXZ\0....").unwrap_err().to_string();
        assert!(error.contains("packed with xz"), "{error}");
        assert!(file(b"").is_err());
        assert!(open_tar(folder.path()).is_err());
    }
}
