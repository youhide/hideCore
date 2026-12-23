//! A volume's files as a tar stream, into a volume and out of one: a `tar` in a container
//! on each side, because Docker's own archive API drops extended attributes and writes the
//! holes of sparse files out. [`migrate`](crate::migrate) carries volumes from one engine
//! to another this way, and [`volumes`](crate::volumes) within one and to files.

use std::fmt;
use std::io::{self, Read, Write};
use std::thread;

use hidecore_platform::ipc::BlockingStream as Socket;
use serde_json::{Map, Value, json};

use crate::docker::{Engine, Payload, end_input, text};

/// Debian 13's slim image, for its GNU tar: the same bytes from any of
/// [`HELPER_REPOSITORIES`], because Docker checks them against the digest.
const HELPER_DIGEST: &str =
    "sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979";

/// Tried in this order: Docker Hub limits how much an address may pull.
const HELPER_REPOSITORIES: [&str; 3] = [
    "docker.io/library/debian",
    "public.ecr.aws/docker/library/debian",
    "mirror.gcr.io/library/debian",
];

/// What both `tar`s must agree on. The labels of SELinux belong to the
/// machine, not to the files.
const TAR_FLAGS: &str = "--file=- --directory=/volume --numeric-owner --acls --xattrs \
     --xattrs-include=* --xattrs-exclude=security.selinux";

/// The writing side found files in a volume that should be new.
pub const NOT_EMPTY: i64 = 90;

/// The reading side's word for files that changed while it read them. What it wrote is a
/// whole tar all the same.
pub const CHANGED: i64 = 1;

/// A volume as Docker is asked for it.
#[derive(Debug)]
pub struct Definition {
    pub name: String,
    pub driver: String,
    pub labels: Value,
    pub options: Value,
}

/// The image that copies, in an engine.
pub struct Helper {
    image: String,
    /// Not there before, so not there after.
    fetched: bool,
}

impl Helper {
    /// Finds it in the engine, or pulls it, which `pulls` hears of first. It is given up
    /// once `goes_on` says no.
    pub fn fetch(
        engine: &Engine,
        name: &str,
        pulls: impl FnOnce(),
        goes_on: impl Fn() -> bool,
    ) -> io::Result<Self> {
        let named = HELPER_REPOSITORIES.map(|repository| format!("{repository}@{HELPER_DIGEST}"));
        for image in [HELPER_DIGEST]
            .into_iter()
            .chain(named.iter().map(String::as_str))
        {
            if engine.find(&format!("/images/{image}/json"))?.is_some() {
                return Ok(Self {
                    image: image.to_owned(),
                    fetched: false,
                });
            }
        }
        pulls();
        let mut errors = Vec::new();
        for (repository, image) in HELPER_REPOSITORIES.iter().zip(named) {
            let query = [("fromImage", *repository), ("tag", HELPER_DIGEST)];
            let pulled = engine.follow_while("/images/create", &query, Payload::Nothing, &goes_on);
            match pulled {
                Ok(()) => {
                    return Ok(Self {
                        image,
                        fetched: true,
                    });
                }
                Err(error) if !goes_on() => return Err(error),
                Err(error) => errors.push(error.to_string()),
            }
        }
        Err(io::Error::other(format!(
            "{name} could not pull the image that copies volumes: {}",
            errors.join("; ")
        )))
    }

    /// Takes it out of the engine again, if it was not there before.
    pub fn remove(self, engine: &Engine) {
        if self.fetched {
            // Left behind, it is only a small image nobody uses.
            let _ = engine.delete(&format!("/images/{}", self.image), &[]);
        }
    }
}

/// What a container writes a volume's files out with.
pub fn reading(gzip: bool) -> String {
    let gzip = if gzip { " --gzip" } else { "" };
    // `*` is for tar, not for the shell.
    format!(
        "set -f; exec tar --create{gzip} --format=posix \
         --pax-option=delete=atime,delete=ctime --sparse {TAR_FLAGS} ."
    )
}

/// What a container fills a volume with, which has to be empty unless what an earlier run
/// left there goes first.
pub fn writing(gzip: bool, over: bool) -> String {
    let gzip = if gzip { " --gzip" } else { "" };
    let prepare = if over {
        "find /volume -mindepth 1 -delete || exit".to_owned()
    } else {
        format!("[ -z \"$(find /volume -mindepth 1 -print -quit)\" ] || exit {NOT_EMPTY}")
    };
    format!(
        "set -f; {prepare}; exec tar --extract{gzip} --preserve-permissions --same-owner \
         --delay-directory-restore {TAR_FLAGS}"
    )
}

/// A container that holds `volume` at `/volume` and runs `script` once
/// started. Made with the volume's definition, it creates a missing volume.
/// `marks` are its labels; `name` is empty for one that Docker names.
pub fn create_container(
    engine: &Engine,
    helper: &Helper,
    volume: &Definition,
    writes: bool,
    script: &str,
    name: &str,
    marks: &[(&str, &str)],
) -> io::Result<String> {
    let marks = marks.iter();
    let marks: Map<_, _> = marks
        .map(|(label, value)| ((*label).to_owned(), (*value).into()))
        .collect();
    let body = json!({
        "Image": helper.image,
        "Entrypoint": ["/bin/sh", "-c", script],
        "Cmd": [],
        "User": "0:0",
        "Labels": marks,
        "AttachStdin": writes,
        "OpenStdin": writes,
        "StdinOnce": writes,
        "AttachStdout": true,
        "AttachStderr": true,
        "HostConfig": {
            // A reader is not needed once it ends; a writer marks its volume
            // until that is whole.
            "AutoRemove": !writes,
            "NetworkMode": "none",
            // The output is the volume: it must not land in a log.
            "LogConfig": { "Type": "none" },
            // For `trusted.*` attributes, which Docker in Docker leaves in
            // its volumes.
            "CapAdd": ["SYS_ADMIN"],
            "Mounts": [{
                "Type": "volume",
                "Source": volume.name,
                "Target": "/volume",
                "ReadOnly": !writes,
                "VolumeOptions": {
                    "NoCopy": true,
                    "Labels": volume.labels,
                    "DriverConfig": { "Name": volume.driver, "Options": volume.options },
                },
            }],
        },
    });
    let query = [("name", name)];
    let query = if name.is_empty() { &[] } else { &query[..] };
    let created = engine.post("/containers/create", query, Payload::Json(&body))?;
    Ok(text(&created["Id"]))
}

pub fn remove_container(engine: &Engine, id: &str) -> io::Result<()> {
    match engine.delete(&format!("/containers/{id}"), &[("force", "1")]) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Runs a container that reads a volume, and hands its tar to `sink`. Returns its exit
/// code and what it complained about.
pub fn drain(
    engine: &Engine,
    reader: &str,
    mut sink: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<(i64, Tail)> {
    let (output, _) = engine.attach(reader, false)?;
    // Waiting starts before it does, or a quick end would be missed.
    let end = wait(engine, reader)?;
    start(engine, reader)?;
    let mut errors = Tail::default();
    output.read(|is_error, bytes| {
        if is_error {
            errors.push(bytes);
            return Ok(());
        }
        sink(bytes)
    })?;
    Ok((exit_code(end)?, errors))
}

/// The input of a writer.
struct Input<'a> {
    socket: &'a Socket,
    /// Why it took no more, if it did not.
    refused: Option<String>,
}

impl Write for Input<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.socket.write(bytes).inspect_err(|error| {
            if error.kind() != io::ErrorKind::Interrupted {
                self.refused = Some(error.to_string());
            }
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

/// Runs a container that writes a volume, with a tar that `feed` sends it. Only after an
/// `Ok` is the writer told that this was all, and any other error of `feed` is that of the
/// whole. Returns the writer's exit code and what it complained about, also when it ended
/// before it had everything.
pub fn fill(
    engine: &Engine,
    writer: &str,
    feed: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<(i64, Tail)> {
    let (messages, socket) = engine.attach(writer, true)?;
    let end = wait(engine, writer)?;
    start(engine, writer)?;
    let mut input = Input {
        socket: &socket,
        refused: None,
    };
    let (fed, code, errors) = thread::scope(|scope| {
        // Its messages are read all along, or a long list of them would
        // block it.
        let says = scope.spawn(move || {
            let mut errors = Tail::default();
            let _ = messages.read(|_, bytes| {
                errors.push(bytes);
                Ok(())
            });
            errors
        });
        // Docker keeps the connection of a container that ended, and what is
        // sent there waits forever: the input ends with the writer.
        let ends = scope.spawn(|| {
            let code = exit_code(end);
            let _ = end_input(&socket);
            code
        });
        let fed = feed(&mut input);
        let _ = if fed.is_ok() || input.refused.is_some() {
            end_input(&socket)
        } else {
            remove_container(engine, writer)
        };
        (
            fed,
            ends.join().expect("only waits"),
            says.join().expect("only reads"),
        )
    });
    match (input.refused, code) {
        (None, code) => fed.and(code),
        // It ended as if it had everything.
        (Some(refused), Ok(0)) => Err(io::Error::other(refused)),
        // The writer says why.
        (Some(_), code) => code,
    }
    .map(|code| (code, errors))
}

fn start(engine: &Engine, container: &str) -> io::Result<()> {
    engine
        .post(
            &format!("/containers/{container}/start"),
            &[],
            Payload::Nothing,
        )
        .map(drop)
}

/// Asks for a container's end. The engine accepts at once, and answers then.
fn wait(engine: &Engine, container: &str) -> io::Result<impl Read + use<>> {
    engine.stream(
        "POST",
        &format!("/containers/{container}/wait"),
        &[("condition", "next-exit")],
        Payload::Nothing,
    )
}

fn exit_code(mut end: impl Read) -> io::Result<i64> {
    let mut answer = String::new();
    end.read_to_string(&mut answer)?;
    let answer: Value = serde_json::from_str(&answer).map_err(io::Error::other)?;
    answer["StatusCode"]
        .as_i64()
        .ok_or_else(|| io::Error::other("the engine did not say how the copy ended"))
}

/// The end of what a `tar` complained about.
#[derive(Default)]
pub struct Tail(Vec<u8>);

impl Tail {
    fn push(&mut self, bytes: &[u8]) {
        const MOST: usize = 1024;
        self.0.extend_from_slice(bytes);
        let excess = self.0.len().saturating_sub(MOST);
        self.0.drain(..excess);
    }
}

impl fmt::Display for Tail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(String::from_utf8_lossy(&self.0).trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_end_of_the_complaints_is_kept() {
        let mut tail = Tail::default();
        tail.push(b" the first of many\n");
        tail.push(&[b'.'; 2000]);
        tail.push(b"the last\n");
        let text = tail.to_string();
        assert!(text.len() <= 1024 && text.ends_with("..the last"), "{text}");
    }
}
