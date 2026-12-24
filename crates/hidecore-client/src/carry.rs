//! A volume's files as a tar stream, from a `tar` in a container: Docker's own archive API
//! drops extended attributes and writes the holes of sparse files out. This is for the
//! volumes of other engines ([`migrate`](crate::migrate)), and for those whose files are there
//! only while a container has them ([`volumes`](crate::volumes)). All others go through the
//! guest's agent ([`tape`](crate::tape)).

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::answer;
use crate::docker::{Engine, Payload, text};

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

/// The labels of SELinux belong to the machine, not to the files. The guest's `tar` has the
/// same options (`tape.rs` in `hidecore-guest`).
const TAR_FLAGS: &str = "--file=- --directory=/volume --numeric-owner --acls --xattrs \
     --xattrs-include=* --xattrs-exclude=security.selinux";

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
        let image = format!("/images/{}", self.image);
        // Its last container is taken away by Docker, which may still be at that. Left
        // behind, it is only a small image nobody uses.
        let deadline = Instant::now() + Duration::from_secs(3);
        while self.fetched
            && engine.delete(&image, &[]).is_err()
            && engine
                .find(&format!("{image}/json"))
                .is_ok_and(|image| image.is_some())
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(100));
        }
    }
}

/// What a container writes a volume's files out with.
fn reading(gzip: bool) -> String {
    let gzip = if gzip { " --gzip" } else { "" };
    // `*` is for tar, not for the shell.
    format!(
        "set -f; exec tar --create{gzip} --format=posix \
         --pax-option=delete=atime,delete=ctime --sparse {TAR_FLAGS} ."
    )
}

/// The labels of a volume as Docker tells them.
pub fn labels(labels: &Value) -> HashMap<String, String> {
    let labels = labels.as_object().into_iter().flatten();
    labels
        .map(|(label, value)| (label.clone(), text(value)))
        .collect()
}

/// A container that writes out what is in `volume` once started. `marks` are its labels.
pub fn create_container(
    engine: &Engine,
    helper: &Helper,
    volume: &Definition,
    gzip: bool,
    marks: &[(&str, &str)],
) -> io::Result<String> {
    let marks = marks.iter();
    let marks: Map<_, _> = marks
        .map(|(label, value)| ((*label).to_owned(), (*value).into()))
        .collect();
    let body = json!({
        "Image": helper.image,
        "Entrypoint": ["/bin/sh", "-c", reading(gzip)],
        "Cmd": [],
        "User": "0:0",
        "Labels": marks,
        "AttachStdout": true,
        "AttachStderr": true,
        "HostConfig": {
            "AutoRemove": true,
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
                "ReadOnly": true,
                "VolumeOptions": {
                    "NoCopy": true,
                    "Labels": volume.labels,
                    "DriverConfig": { "Name": volume.driver, "Options": volume.options },
                },
            }],
        },
    });
    let created = engine.post("/containers/create", &[], Payload::Json(&body))?;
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
    let output = engine.attach(reader)?;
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

fn exit_code(end: impl Read) -> io::Result<i64> {
    answer::json(end)?["StatusCode"]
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
