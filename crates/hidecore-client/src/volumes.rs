//! Volumes made, duplicated, written to a tar file and made from one. What there is goes
//! through [`carry`](crate::carry), so owners, attributes and holes stay as they are.
//!
//! What is written is always new: no volume that is there is written to. One that is being
//! filled is held by a container named `unfinished-` and its name until it is whole.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::carry::{self, CHANGED, Definition, Helper, NOT_EMPTY, remove_container};
use crate::docker::{Engine, Payload, text};
use crate::model::{Container, ContainerState, array};
use crate::show::Size;
use crate::work::{Part, Worker};

/// On the containers that copy; its value is the volume's name.
const LABEL: &str = "io.github.youhide.hidecore.volume";

/// These say what a volume is to a project, or that it is a container's alone: a copy with
/// them would be deleted with those.
const NOT_COPIED: [&str; 2] = ["com.docker.compose.", "com.docker.volume.anonymous"];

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

/// Copies all that is in the volume `from` into a new one, `to`.
pub fn duplicate(
    engine: &Engine,
    from: &str,
    to: &str,
    care: Care,
    worker: &Worker,
) -> io::Result<()> {
    check_new(engine, to)?;
    let source = definition(engine, from)?;
    let copy = Definition {
        name: to.to_owned(),
        // Its files are its own, wherever those of the other are.
        driver: "local".to_owned(),
        options: Value::Null,
        labels: labels_of_copy(&source.labels),
    };
    let size = size(engine, from)?;
    with_helper(engine, worker, |helper| {
        let (copied, left) = quietly(engine, from, care, worker, || {
            worker.step(format!("Copying {from}"));
            let mut progress = Progress::new(worker, size);
            make(engine, helper, &copy, false, |input| {
                read(engine, helper, &source, false, care, worker, |bytes| {
                    input.write_all(bytes)?;
                    progress.add(bytes.len())
                })
            })
        });
        settle(copied, left)
    })?;
    worker.say(format!("{to} has all that is in {from}"));
    Ok(())
}

/// Writes all that is in a volume to a tar file, compressed if its name ends as those do.
/// The file has its name only once it is whole.
pub fn export(
    engine: &Engine,
    name: &str,
    to: &Path,
    care: Care,
    worker: &Worker,
) -> io::Result<()> {
    let source = definition(engine, name)?;
    let gzip = is_gzip(to);
    let size = if gzip { None } else { size(engine, name)? };
    let mut file = Unfinished::create(to)?;
    with_helper(engine, worker, |helper| {
        let (copied, left) = quietly(engine, name, care, worker, || {
            worker.step(format!("Reading {name}"));
            let mut progress = Progress::new(worker, size);
            read(engine, helper, &source, gzip, care, worker, |bytes| {
                file.write(bytes)?;
                progress.add(bytes.len())
            })
        });
        // The containers go on by now.
        settle(copied.and_then(|()| file.finish()), left)
    })?;
    worker.say(format!("Saved {}", to.display()));
    Ok(())
}

/// Makes a volume with all that is in a tar file, plain or compressed with gzip.
pub fn import(engine: &Engine, from: &Path, name: &str, worker: &Worker) -> io::Result<()> {
    check_new(engine, name)?;
    let (mut file, total, gzip) = open_tar(from)?;
    let new = Definition {
        name: name.to_owned(),
        driver: "local".to_owned(),
        options: Value::Null,
        labels: Value::Null,
    };
    with_helper(engine, worker, |helper| {
        worker.step(format!("Filling {name}"));
        let mut progress = Progress::new(worker, Some(total));
        make(engine, helper, &new, gzip, |input| {
            let mut buffer = vec![0; 256 * 1024];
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
        })
    })?;
    worker.say(format!("{name} has all that is in {}", from.display()));
    Ok(())
}

/// Whether Docker takes it, so that it can be part of a request's path.
fn is_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() > 1
        && bytes
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

fn check_new(engine: &Engine, name: &str) -> io::Result<()> {
    if !is_name(name) {
        return Err(io::Error::other(
            "a name has two characters or more: letters without accents, digits, and after \
             the first also dots, dashes and underscores",
        ));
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

fn labels_of_copy(labels: &Value) -> Value {
    let mut labels = labels.clone();
    if let Some(labels) = labels.as_object_mut() {
        labels.retain(|label, _| !NOT_COPIED.iter().any(|not| label.starts_with(not)));
    }
    labels
}

/// The bytes of its files, where Docker knows them.
fn size(engine: &Engine, name: &str) -> io::Result<Option<u64>> {
    let usage = engine.get("/system/df", &[("type", "volume")])?;
    let mut volumes = array(&usage["Volumes"]).iter();
    let volume = volumes.find(|volume| volume["Name"] == name);
    Ok(volume.and_then(|volume| volume["UsageData"]["Size"].as_u64()))
}

fn with_helper(
    engine: &Engine,
    worker: &Worker,
    run: impl FnOnce(&Helper) -> io::Result<()>,
) -> io::Result<()> {
    let pulls = || worker.step("Docker downloads what copies volumes");
    let helper = Helper::fetch(engine, "Docker", pulls, || !worker.is_stopped())?;
    let done = run(&helper);
    helper.remove(engine);
    done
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

/// Hands a volume's tar to `sink`.
fn read(
    engine: &Engine,
    helper: &Helper,
    volume: &Definition,
    gzip: bool,
    care: Care,
    worker: &Worker,
    sink: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let marks = [(LABEL, volume.name.as_str())];
    let script = carry::reading(gzip);
    let reader = carry::create_container(engine, helper, volume, false, &script, "", &marks)?;
    let ended = carry::drain(engine, &reader, sink);
    // It removes itself when it ends well.
    let _ = remove_container(engine, &reader);
    match ended? {
        (0, _) => Ok(()),
        (CHANGED, errors) if care == Care::AsIs => {
            for line in errors.to_string().lines() {
                worker.say(line);
            }
            Ok(())
        }
        (CHANGED, errors) => Err(io::Error::other(format!(
            "its files changed during the copy: {errors}"
        ))),
        (code, errors) => Err(io::Error::other(format!(
            "reading it failed ({code}): {errors}"
        ))),
    }
}

/// Makes a volume, filled with the tar that `feed` sends. If that fails, there is none.
fn make(
    engine: &Engine,
    helper: &Helper,
    new: &Definition,
    gzip: bool,
    feed: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    // The image that copies may have taken a while to come.
    check_new(engine, &new.name)?;
    let marks = [(LABEL, new.name.as_str())];
    let mark = format!("unfinished-{}", new.name);
    let script = carry::writing(gzip, false);
    let writer = carry::create_container(engine, helper, new, true, &script, &mark, &marks)?;
    let filled = carry::fill(engine, &writer, feed);
    remove_container(engine, &writer)?;
    let error = match filled {
        Ok((0, _)) => return Ok(()),
        // Somebody made and filled one meanwhile.
        Ok((NOT_EMPTY, _)) => return Err(already_there(&new.name)),
        Ok((code, errors)) => io::Error::other(format!("writing it failed ({code}): {errors}")),
        Err(error) => error,
    };
    // Half a volume must not pass for a whole one.
    engine.delete(&format!("/volumes/{}", new.name), &[])?;
    Err(error)
}

/// Whether a file of this name is compressed with gzip.
fn is_gzip(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name.to_lowercase();
    name.ends_with(".gz") || name.ends_with(".tgz")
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

/// A file that has another name until it is whole. Dropped before, it is gone.
struct Unfinished {
    file: File,
    at: Option<PathBuf>,
    to: PathBuf,
}

impl Unfinished {
    fn create(to: &Path) -> io::Result<Self> {
        let name = to.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        if to.is_dir() {
            return Err(io::Error::other(format!("{} is a folder", to.display())));
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        // What is in a volume was for its containers only.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut number = 1;
        loop {
            let mut other = name.to_owned();
            other.push(".unfinished");
            if number > 1 {
                other.push(format!("-{number}"));
            }
            let at = to.with_file_name(other);
            match options.open(&at) {
                Ok(file) => {
                    return Ok(Self {
                        file,
                        at: Some(at),
                        to: to.to_owned(),
                    });
                }
                // Of an app that was killed, or another copy that goes on.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists && number < 100 => {
                    number += 1;
                }
                Err(error) => {
                    return Err(io::Error::other(format!("{}: {error}", at.display())));
                }
            }
        }
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let written = self.file.write_all(bytes);
        written.map_err(|error| io::Error::other(format!("{}: {error}", self.to.display())))
    }

    fn finish(&mut self) -> io::Result<()> {
        self.file.sync_all()?;
        if let Some(at) = &self.at {
            fs::rename(at, &self.to)?;
            self.at = None;
        }
        Ok(())
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        if let Some(at) = &self.at {
            let _ = fs::remove_file(at);
        }
    }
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
        if self.worker.is_stopped() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.done += bytes as u64;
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
    fn names_that_docker_takes() {
        for name in ["data", "shop_db-1.old", "0f"] {
            assert!(is_name(name), "{name}");
        }
        for name in [
            "",
            "a",
            ".hidden",
            "-x",
            "a/b",
            "a b",
            "caf\u{e9}",
            "..",
            "a?x",
        ] {
            assert!(!is_name(name), "{name}");
        }
    }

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
        assert_eq!(labels_of_copy(&labels), json!({ "owner": "me" }));
        assert_eq!(labels_of_copy(&Value::Null), Value::Null);
    }

    #[test]
    fn a_file_has_its_name_once_it_is_whole() {
        let folder = tempfile::tempdir().unwrap();
        let to = folder.path().join("data.tar");
        let there = || {
            let mut names: Vec<_> = fs::read_dir(folder.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };
        fs::write(&to, "the one before").unwrap();
        let mut one = Unfinished::create(&to).unwrap();
        one.write(b"half").unwrap();
        let other = Unfinished::create(&to).unwrap();
        assert_eq!(
            there(),
            ["data.tar", "data.tar.unfinished", "data.tar.unfinished-2"]
        );
        drop(other);
        assert_eq!(fs::read(&to).unwrap(), b"the one before");
        one.finish().unwrap();
        drop(one);
        assert_eq!(there(), ["data.tar"]);
        assert_eq!(fs::read(&to).unwrap(), b"half");

        assert!(Unfinished::create(folder.path()).is_err());
        assert!(Unfinished::create(&folder.path().join("no/such.tar")).is_err());
        assert_eq!(there(), ["data.tar"]);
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
        assert!(is_gzip(Path::new("a.tar.GZ")) && is_gzip(Path::new("a.tgz")));
        assert!(!is_gzip(Path::new("gz.tar")));
    }
}
