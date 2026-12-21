//! `hidecore migrate`: copies images and volumes from another Docker engine
//! into hideCore (ADR 0016), between any two engines reached through a
//! socket.
//!
//! - Images go through `docker save` and `docker load`'s own API calls, so
//!   they keep their tags.
//! - Volumes go from a `tar` in a container on one side to a `tar` in a
//!   container on the other: Docker's own archive API drops extended
//!   attributes and writes the holes of sparse files out.
//!
//! Nothing in the source is changed, and nothing the target already has is
//! overwritten. A volume being copied is held by a container labelled
//! [`LABEL`] until it is whole: finding one says that an earlier run was cut
//! short there, and that volume starts over.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use hidecore_client::docker::{Engine, Payload, end_input, text};
use serde_json::{Value, json};

use crate::context;

/// On the containers that copy; its value is the volume's name.
const LABEL: &str = "io.github.youhide.hidecore.migrate";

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
const NOT_EMPTY: i64 = 90;

/// One of the two engines, and what to call it.
pub struct Side {
    pub engine: Engine,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// Say what would be copied, and copy nothing.
    pub dry_run: bool,
    /// Copy the volumes Docker named itself, too.
    pub anonymous_volumes: bool,
}

/// Where the engine called `from` listens: an engine hideCore knows, or any
/// Docker context's name.
pub fn find_source(from: &str, docker_config: &Path, home: &Path) -> io::Result<(String, PathBuf)> {
    let (name, context, usual) = match from {
        "orbstack" => ("OrbStack", from, Some(".orbstack/run/docker.sock")),
        "docker-desktop" => (
            "Docker Desktop",
            "desktop-linux",
            Some(".docker/run/docker.sock"),
        ),
        other => (other, other, None),
    };
    let socket = match (context::host(docker_config, context)?, usual) {
        (Some(host), _) => host
            .strip_prefix("unix://")
            .map(PathBuf::from)
            .ok_or_else(|| {
                io::Error::other(format!(
                    "{name} listens on {host}: only engines on this machine can be copied from"
                ))
            })?,
        (None, Some(usual)) => home.join(usual),
        (None, None) => {
            return Err(io::Error::other(format!(
                "no engine called {from}: use orbstack, docker-desktop, or a name from \
                 `docker context ls`"
            )));
        }
    };
    Ok((name.to_owned(), socket))
}

impl Side {
    pub fn connect(name: &str, socket: &Path) -> io::Result<Self> {
        let engine = Engine::connect(socket).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => io::Error::other(
                format!("{name} is not running: start it, then run this again"),
            ),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
                io::Error::other(format!("{name} does not answer"))
            }
            _ => io::Error::other(format!("{name}: {error}")),
        })?;
        Ok(Self {
            engine,
            name: name.to_owned(),
        })
    }
}

#[derive(Debug)]
struct Image {
    id: String,
    tags: Vec<String>,
    size: u64,
    /// The platforms whose content the engine really has, by manifest: an
    /// image for many platforms is usually pulled for one. Empty when the
    /// engine does not say.
    platforms: BTreeSet<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum ImageStep {
    Copy(Vec<String>),
    /// The target has the image, under other tags.
    Tag(Vec<String>),
    Nothing,
}

#[derive(Debug)]
struct Volume {
    name: String,
    driver: String,
    labels: Value,
    options: Value,
    /// As its files say, holes included. Unknown on some engines.
    size: Option<u64>,
    /// The running containers that use it, in the source.
    used_by: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum VolumeStep {
    Copy,
    /// Copy again: these containers hold what an earlier run left.
    StartOver(Vec<String>),
    /// Only its definition: its files are elsewhere, such as on a server.
    Define,
    Exists,
    OtherDriver,
}

/// What happened, or would.
#[derive(Debug, Default)]
pub struct Report {
    pub images: usize,
    pub image_bytes: u64,
    pub volumes: usize,
    pub volume_bytes: u64,
    /// Images the target already had.
    pub images_there: usize,
    /// Tags that name another image in the target.
    pub other_images: Vec<String>,
    /// Volumes whose name the target already had.
    pub volumes_there: Vec<String>,
    pub untagged_images: usize,
    pub anonymous_volumes: usize,
    pub other_drivers: Vec<String>,
    pub failed: Vec<(String, String)>,
}

/// Copies what `target` lacks. Only what stops everything is an error: what
/// fails on its own is in the report.
pub fn migrate(source: &Side, target: &Side, options: Options) -> io::Result<Report> {
    let id = source.engine.id()?;
    if id == target.engine.id()? && !id.is_empty() {
        return Err(io::Error::other(format!(
            "{} is {} itself",
            source.name, target.name
        )));
    }
    let mut report = Report::default();
    let images = plan_images(source, target, &mut report)?;
    let volumes = plan_volumes(source, target, options, &mut report)?;
    for (volume, step) in &volumes {
        if matches!(step, VolumeStep::Copy | VolumeStep::StartOver(_)) && !volume.used_by.is_empty()
        {
            eprintln!(
                "Warning: {} is using the volume {}. Its copy may catch a write halfway: \
                 stop it first for a clean one.",
                volume.used_by.join(", "),
                volume.name
            );
        }
    }
    if options.dry_run {
        for (image, step) in &images {
            if let ImageStep::Copy(tags) | ImageStep::Tag(tags) = step {
                let copied = matches!(step, ImageStep::Copy(_));
                let size = if copied { image.size } else { 0 };
                report.images += 1;
                report.image_bytes += size;
                println!("  image   {}  {}", tags.join(", "), Size(size));
            }
        }
        for (volume, step) in &volumes {
            if matches!(step, VolumeStep::Exists | VolumeStep::OtherDriver) {
                continue;
            }
            report.volumes += 1;
            report.volume_bytes += volume.size.unwrap_or(0);
            match volume.size {
                Some(size) => println!("  volume  {}  {}", volume.name, Size(size)),
                None => println!("  volume  {}", volume.name),
            }
        }
        return Ok(report);
    }

    for (image, step) in &images {
        let (tags, copied) = match step {
            ImageStep::Copy(tags) => (tags, copy_image(source, target, image, tags)),
            ImageStep::Tag(tags) => (tags, tag_image(target, image, tags).map(|()| 0)),
            ImageStep::Nothing => continue,
        };
        let name = tags.join(", ");
        match copied {
            Ok(bytes) => {
                report.images += 1;
                report.image_bytes += bytes;
                println!("  image   {name}  {}", Size(bytes));
            }
            Err(error) => report.fail("image", &name, &error),
        }
    }
    let copies = volumes
        .iter()
        .any(|(_, step)| matches!(step, VolumeStep::Copy | VolumeStep::StartOver(_)));
    let helpers = copies.then(|| Helpers::fetch(source, target));
    for (volume, step) in &volumes {
        let stale = match step {
            VolumeStep::Copy => &[][..],
            VolumeStep::StartOver(containers) => containers,
            VolumeStep::Define => {
                match define_volume(target, volume) {
                    Ok(()) => {
                        report.volumes += 1;
                        println!("  volume  {}  (its definition)", volume.name);
                    }
                    Err(error) => report.fail("volume", &volume.name, &error),
                }
                continue;
            }
            VolumeStep::Exists | VolumeStep::OtherDriver => continue,
        };
        let copied = match helpers.as_ref().expect("fetched for the copies") {
            Ok(helpers) => copy_volume(source, target, helpers, volume, stale),
            Err(error) => Err(io::Error::other(error.to_string())),
        };
        match copied {
            Ok(bytes) => {
                report.volumes += 1;
                report.volume_bytes += bytes;
                println!("  volume  {}  {}", volume.name, Size(bytes));
            }
            Err(error) => report.fail("volume", &volume.name, &error),
        }
    }
    if let Some(Ok(helpers)) = helpers {
        helpers.remove(source, target);
    }
    Ok(report)
}

impl Report {
    fn fail(&mut self, kind: &str, name: &str, error: &io::Error) {
        eprintln!("  {kind}  {name}  FAILED: {error}");
        self.failed
            .push((format!("{kind} {name}"), error.to_string()));
    }

    /// The summary, for the user.
    pub fn print(&self, source: &str, target: &str, dry_run: bool) {
        println!(
            "\n{} {} ({}) and {} ({}) from {source} to {target}.",
            if dry_run { "Would copy" } else { "Copied" },
            count(self.images, "image"),
            Size(self.image_bytes),
            count(self.volumes, "volume"),
            Size(self.volume_bytes),
        );
        if dry_run && self.images > 1 {
            println!("Images share layers, so they take less than that together.");
        }
        if self.images_there > 0 {
            println!(
                "Already in {target}: {}.",
                count(self.images_there, "image")
            );
        }
        if !self.volumes_there.is_empty() {
            println!(
                "Left as they are, since {target} has volumes with these names: {}. To copy one \
                 again, delete it from {target} first.",
                self.volumes_there.join(", ")
            );
        }
        if !self.other_images.is_empty() {
            println!(
                "Left as they are, since these tags are other images in {target}: {}.",
                self.other_images.join(", ")
            );
        }
        if self.untagged_images > 0 {
            println!(
                "Not copied: {} without a tag.",
                count(self.untagged_images, "image")
            );
        }
        if self.anonymous_volumes > 0 {
            println!(
                "Not copied: {} without a name of its own (--anonymous-volumes copies them).",
                count(self.anonymous_volumes, "volume")
            );
        }
        if !self.other_drivers.is_empty() {
            println!(
                "Not copied, since a plugin keeps them: {}.",
                self.other_drivers.join(", ")
            );
        }
        if !self.failed.is_empty() {
            let failed: Vec<_> = self.failed.iter().map(|(what, _)| what.as_str()).collect();
            println!("Failed, for the reasons above: {}.", failed.join(", "));
        }
        println!(
            "Containers, networks and the build cache are not migrated: create the containers \
             again in {target}, with `docker compose up` or `docker run`. {source} still has \
             everything."
        );
    }
}

fn count(number: usize, what: &str) -> String {
    format!("{number} {what}{}", if number == 1 { "" } else { "s" })
}

// Images

fn plan_images(
    source: &Side,
    target: &Side,
    report: &mut Report,
) -> io::Result<Vec<(Image, ImageStep)>> {
    let there = images(&target.engine)?;
    let mut plan = Vec::new();
    for image in images(&source.engine)? {
        if image.tags.is_empty() {
            report.untagged_images += 1;
            continue;
        }
        let original = source.engine.get(&image_path(&image.id), &[])?;
        let same_id = there.iter().find(|other| other.id == image.id);
        // The same image can lack a platform the source has.
        let whole = same_id.is_none_or(|other| image.platforms.is_subset(&other.platforms));
        let mut missing = Vec::new();
        let mut present = 0;
        for tag in &image.tags {
            match target.engine.find(&image_path(tag))? {
                None => missing.push(tag.clone()),
                Some(other) if !same_image(&original, &other) => {
                    report.other_images.push(tag.clone());
                }
                Some(_) if !whole => missing.push(tag.clone()),
                Some(_) => present += 1,
            }
        }
        let step = if missing.is_empty() {
            report.images_there += usize::from(present > 0);
            ImageStep::Nothing
        } else if same_id.is_some() && whole {
            ImageStep::Tag(missing)
        } else {
            ImageStep::Copy(missing)
        };
        plan.push((image, step));
    }
    Ok(plan)
}

fn images(engine: &Engine) -> io::Result<Vec<Image>> {
    let list = engine.get("/images/json", &[("manifests", "1")])?;
    let mut images: Vec<_> = array(&list).iter().map(image).collect();
    images.sort_by(|one, other| one.tags.cmp(&other.tags));
    Ok(images)
}

fn image(summary: &Value) -> Image {
    Image {
        id: text(&summary["Id"]),
        // Loading an image named only by its digest leaves it nameless.
        tags: array(&summary["RepoTags"])
            .iter()
            .filter_map(Value::as_str)
            .filter(|tag| !tag.contains('@') && !tag.contains("<none>"))
            .map(str::to_owned)
            .collect(),
        size: summary["Size"].as_u64().unwrap_or(0),
        platforms: array(&summary["Manifests"])
            .iter()
            .filter(|manifest| manifest["Kind"] == "image" && manifest["Available"] == true)
            .map(|manifest| text(&manifest["ID"]))
            .collect(),
    }
}

fn image_path(reference: &str) -> String {
    format!("/images/{reference}/json")
}

/// Whether two engines hold the same image. Its ID is its manifest's digest
/// in one image store and its configuration's in the other, so what the
/// image is made of decides when the IDs differ.
fn same_image(one: &Value, other: &Value) -> bool {
    one["Id"] == other["Id"]
        || (!array(&one["RootFS"]["Layers"]).is_empty()
            && ["RootFS", "Created", "Architecture", "Os", "Config"]
                .iter()
                .all(|field| one[field] == other[field]))
}

fn copy_image(source: &Side, target: &Side, image: &Image, tags: &[String]) -> io::Result<u64> {
    let names: Vec<_> = tags.iter().map(|tag| ("names", tag.as_str())).collect();
    let saved = source
        .engine
        .stream("GET", "/images/get", &names, Payload::Nothing)?;
    let mut tar = Metered {
        tar: saved,
        progress: Progress::new(&tags.join(", "), None),
    };
    target
        .engine
        .follow("/images/load", &[("quiet", "1")], Payload::Tar(&mut tar))?;
    let bytes = tar.progress.done;
    drop(tar);
    let original = source.engine.get(&image_path(&image.id), &[])?;
    for tag in tags {
        match target.engine.find(&image_path(tag))? {
            Some(copy) if same_image(&original, &copy) => {}
            _ => {
                return Err(io::Error::other(format!(
                    "{} did not end up with the same {tag}",
                    target.name
                )));
            }
        }
    }
    Ok(bytes)
}

fn tag_image(target: &Side, image: &Image, tags: &[String]) -> io::Result<()> {
    for reference in tags {
        // The last colon, since a registry's port has one too.
        let (repository, tag) = reference
            .rsplit_once(':')
            .ok_or_else(|| io::Error::other(format!("{reference} has no tag")))?;
        target.engine.post(
            &format!("/images/{}/tag", image.id),
            &[("repo", repository), ("tag", tag)],
            Payload::Nothing,
        )?;
    }
    Ok(())
}

// Volumes

fn plan_volumes(
    source: &Side,
    target: &Side,
    options: Options,
    report: &mut Report,
) -> io::Result<Vec<(Volume, VolumeStep)>> {
    let there: BTreeSet<String> = array(&target.engine.get("/volumes", &[])?["Volumes"])
        .iter()
        .map(|volume| text(&volume["Name"]))
        .collect();
    let mut left = left_behind(target)?;
    let mut plan = Vec::new();
    for (volume, anonymous) in volumes(source)? {
        if anonymous && !options.anonymous_volumes {
            report.anonymous_volumes += 1;
            continue;
        }
        let step = if let Some(containers) = left.remove(&volume.name) {
            VolumeStep::StartOver(containers)
        } else if there.contains(&volume.name) {
            report.volumes_there.push(volume.name.clone());
            VolumeStep::Exists
        } else if volume.driver != "local" {
            report.other_drivers.push(volume.name.clone());
            VolumeStep::OtherDriver
        } else if !volume.options["type"].is_null() || !volume.options["device"].is_null() {
            VolumeStep::Define
        } else {
            VolumeStep::Copy
        };
        plan.push((volume, step));
    }
    Ok(plan)
}

/// The source's volumes, each with whether Docker named it itself.
fn volumes(source: &Side) -> io::Result<Vec<(Volume, bool)>> {
    let engine = &source.engine;
    let usage = engine.get("/system/df", &[("type", "volume")])?;
    let sizes: BTreeMap<String, u64> = array(&usage["Volumes"])
        .iter()
        .filter_map(|volume| {
            // -1 when the engine does not know.
            let size = volume["UsageData"]["Size"].as_i64()?;
            Some((text(&volume["Name"]), u64::try_from(size).ok()?))
        })
        .collect();
    let mut used_by: BTreeMap<String, Vec<String>> = BTreeMap::new();
    // Without `all`, only those that run.
    for container in array(&engine.get("/containers/json", &[])?) {
        if !container["Labels"][LABEL].is_null() {
            continue;
        }
        let name = array(&container["Names"])
            .first()
            .map_or_else(|| text(&container["Id"]), text);
        for mount in array(&container["Mounts"]) {
            if mount["Type"] == "volume" {
                used_by
                    .entry(text(&mount["Name"]))
                    .or_default()
                    .push(name.trim_start_matches('/').to_owned());
            }
        }
    }
    let mut volumes: Vec<_> = array(&engine.get("/volumes", &[])?["Volumes"])
        .iter()
        .map(|volume| {
            let name = text(&volume["Name"]);
            let labels = volume["Labels"].clone();
            let anonymous = !labels["com.docker.volume.anonymous"].is_null()
                || (name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit()));
            let volume = Volume {
                driver: text(&volume["Driver"]),
                options: volume["Options"].clone(),
                size: sizes.get(&name).copied(),
                used_by: used_by.remove(&name).unwrap_or_default(),
                labels,
                name,
            };
            (volume, anonymous)
        })
        .collect();
    volumes.sort_by(|(one, _), (other, _)| one.name.cmp(&other.name));
    Ok(volumes)
}

/// The volumes an earlier run left half copied, with the containers that
/// say so.
fn left_behind(target: &Side) -> io::Result<BTreeMap<String, Vec<String>>> {
    let filters = json!({ "label": [LABEL] }).to_string();
    // The end of an interrupted run takes a moment to reach its containers.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let list = target
            .engine
            .get("/containers/json", &[("all", "1"), ("filters", &filters)])?;
        let running = array(&list)
            .iter()
            .any(|container| container["State"] == "running");
        if !running {
            let mut left: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for container in array(&list) {
                left.entry(text(&container["Labels"][LABEL]))
                    .or_default()
                    .push(text(&container["Id"]));
            }
            return Ok(left);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other(format!(
                "another migration to {} is running",
                target.name
            )));
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn define_volume(target: &Side, volume: &Volume) -> io::Result<()> {
    let body = json!({
        "Name": volume.name,
        "Driver": volume.driver,
        "DriverOpts": volume.options,
        "Labels": volume.labels,
    });
    target
        .engine
        .post("/volumes/create", &[], Payload::Json(&body))
        .map(drop)
}

/// The image that copies, in both engines.
struct Helpers {
    source: Helper,
    target: Helper,
}

struct Helper {
    image: String,
    /// Not there before, so not there after.
    fetched: bool,
}

impl Helpers {
    fn fetch(source: &Side, target: &Side) -> io::Result<Self> {
        Ok(Self {
            source: Helper::fetch(source)?,
            target: Helper::fetch(target)?,
        })
    }

    fn remove(self, source: &Side, target: &Side) {
        for (side, helper) in [(source, self.source), (target, self.target)] {
            if helper.fetched {
                // Left behind, it is only a small image nobody uses.
                let _ = side
                    .engine
                    .delete(&format!("/images/{}", helper.image), &[]);
            }
        }
    }
}

impl Helper {
    fn fetch(side: &Side) -> io::Result<Self> {
        let named = HELPER_REPOSITORIES.map(|repository| format!("{repository}@{HELPER_DIGEST}"));
        for image in [HELPER_DIGEST]
            .into_iter()
            .chain(named.iter().map(String::as_str))
        {
            if side.engine.find(&image_path(image))?.is_some() {
                return Ok(Self {
                    image: image.to_owned(),
                    fetched: false,
                });
            }
        }
        let mut errors = Vec::new();
        for (repository, image) in HELPER_REPOSITORIES.iter().zip(named) {
            let query = [("fromImage", *repository), ("tag", HELPER_DIGEST)];
            match side
                .engine
                .follow("/images/create", &query, Payload::Nothing)
            {
                Ok(()) => {
                    return Ok(Self {
                        image,
                        fetched: true,
                    });
                }
                Err(error) => errors.push(error.to_string()),
            }
        }
        Err(io::Error::other(format!(
            "{} could not pull the image that copies volumes: {}",
            side.name,
            errors.join("; ")
        )))
    }
}

/// A container that holds `volume` at `/volume` and runs `script` once
/// started. Made with the volume's definition, it creates a missing volume
/// already marked as unfinished.
fn create_container(
    side: &Side,
    helper: &Helper,
    volume: &Volume,
    writes: bool,
    script: &str,
) -> io::Result<String> {
    let mut labels = serde_json::Map::new();
    labels.insert(LABEL.to_owned(), volume.name.as_str().into());
    let body = json!({
        "Image": helper.image,
        "Entrypoint": ["/bin/sh", "-c", script],
        "Cmd": [],
        "User": "0:0",
        "Labels": labels,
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
    let created = side
        .engine
        .post("/containers/create", &[], Payload::Json(&body))?;
    Ok(text(&created["Id"]))
}

fn remove_container(side: &Side, id: &str) -> io::Result<()> {
    match side
        .engine
        .delete(&format!("/containers/{id}"), &[("force", "1")])
    {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn copy_volume(
    source: &Side,
    target: &Side,
    helpers: &Helpers,
    volume: &Volume,
    stale: &[String],
) -> io::Result<u64> {
    let fresh = stale.is_empty();
    if fresh {
        // It may be hours since the plan.
        if target
            .engine
            .find(&format!("/volumes/{}", volume.name))?
            .is_some()
        {
            return Err(io::Error::other(format!(
                "{} has a volume with that name now",
                target.name
            )));
        }
    } else {
        let filters = json!({ "volume": [volume.name] }).to_string();
        let users = target
            .engine
            .get("/containers/json", &[("all", "1"), ("filters", &filters)])?;
        if let Some(user) = array(&users)
            .iter()
            .find(|container| container["Labels"][LABEL].is_null())
        {
            return Err(io::Error::other(format!(
                "an earlier copy was cut short, and the container {} in {} uses what there is: \
                 delete that container first",
                text(&user["Names"][0]).trim_start_matches('/'),
                target.name
            )));
        }
    }
    let read = format!(
        "exec tar --create --format=posix --pax-option=delete=atime,delete=ctime --sparse \
         {TAR_FLAGS} ."
    );
    let prepare = if fresh {
        format!("[ -z \"$(find /volume -mindepth 1 -print -quit)\" ] || exit {NOT_EMPTY}")
    } else {
        "find /volume -mindepth 1 -delete || exit".to_owned()
    };
    let write = format!(
        "{prepare}; exec tar --extract --preserve-permissions --same-owner \
         --delay-directory-restore {TAR_FLAGS}"
    );
    // `*` is for tar, not for the shell.
    let [read, write] = [read, write].map(|script| format!("set -f; {script}"));

    let writer = create_container(target, &helpers.target, volume, true, &write)?;
    // The new container marks the volume from here on.
    for container in stale {
        remove_container(target, container)?;
    }
    let mut touched = true;
    let copied =
        create_container(source, &helpers.source, volume, false, &read).and_then(|reader| {
            let copied = pipe(source, &reader, target, &writer, volume, &mut touched);
            // It removes itself when it ends well.
            let _ = remove_container(source, &reader);
            copied
        });
    remove_container(target, &writer)?;
    if copied.is_err() && touched {
        // Half a volume must not pass for a whole one.
        target
            .engine
            .delete(&format!("/volumes/{}", volume.name), &[])?;
    }
    copied
}

/// Runs both containers, the reader's output into the writer's input.
/// `touched` turns false when the volume turned out to be someone else's.
fn pipe(
    source: &Side,
    reader: &str,
    target: &Side,
    writer: &str,
    volume: &Volume,
    touched: &mut bool,
) -> io::Result<u64> {
    let (output, _) = source.engine.attach(reader, false)?;
    let (messages, input) = target.engine.attach(writer, true)?;
    // Waiting starts before they do, or a quick end would be missed.
    let read_end = wait(&source.engine, reader)?;
    let write_end = wait(&target.engine, writer)?;
    start(&target.engine, writer)?;
    start(&source.engine, reader)?;

    let mut progress = Progress::new(&volume.name, volume.size);
    let mut read_errors = Tail::default();
    let mut refused = None;
    let (read, write, write_errors) = thread::scope(|scope| {
        // Its messages are read all along, or a long list of them would
        // block it.
        let writer_says = scope.spawn(move || {
            let mut errors = Tail::default();
            let _ = messages.read(|_, bytes| {
                errors.push(bytes);
                Ok(())
            });
            errors
        });
        // Docker keeps the connection of a container that ended, and what is
        // sent there waits forever: the input ends with the writer.
        let writer_ends = scope.spawn(|| {
            let code = exit_code(write_end);
            let _ = end_input(&input);
            code
        });
        let sent = output.read(|is_error, bytes| {
            if is_error {
                read_errors.push(bytes);
                return Ok(());
            }
            (&input).write_all(bytes).inspect_err(|error| {
                refused = Some(error.to_string());
            })?;
            progress.add(bytes.len());
            Ok(())
        });
        // How the reader ended is asked before the writer is told that this
        // was all.
        let read = if refused.is_some() {
            Ok(0)
        } else {
            sent.and_then(|()| exit_code(read_end))
        };
        let _ = match read {
            Ok(0) => end_input(&input),
            _ => remove_container(target, writer),
        };
        (
            read,
            writer_ends.join().expect("only waits"),
            writer_says.join().expect("only reads"),
        )
    });
    match read? {
        0 => {}
        1 => {
            return Err(io::Error::other(format!(
                "its files changed during the copy: stop {} and run this again",
                if volume.used_by.is_empty() {
                    "what uses it".to_owned()
                } else {
                    volume.used_by.join(", ")
                }
            )));
        }
        code => {
            return Err(io::Error::other(format!(
                "reading it failed ({code}): {read_errors}"
            )));
        }
    }
    match write? {
        0 if refused.is_none() => Ok(progress.done),
        NOT_EMPTY => {
            *touched = false;
            Err(io::Error::other(format!(
                "{} has a volume with that name now",
                target.name
            )))
        }
        code => Err(io::Error::other(format!(
            "writing it failed ({code}): {write_errors}{}",
            refused.unwrap_or_default()
        ))),
    }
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
fn wait(engine: &Engine, container: &str) -> io::Result<impl Read> {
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

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// The end of what a `tar` complained about.
#[derive(Default)]
struct Tail(Vec<u8>);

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

/// Bytes, as Docker writes them.
struct Size(u64);

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const UNITS: [&str; 4] = ["kB", "MB", "GB", "TB"];
        if self.0 < 1000 {
            return write!(f, "{} B", self.0);
        }
        let mut size = self.0 as f64 / 1000.0;
        let mut unit = 0;
        while size >= 999.5 && unit + 1 < UNITS.len() {
            size /= 1000.0;
            unit += 1;
        }
        let decimals = usize::from(size < 99.95);
        write!(f, "{size:.decimals$} {}", UNITS[unit])
    }
}

/// How far a copy is, on a line that writes over itself. Only for a person:
/// a log gets the finished lines alone.
struct Progress {
    name: String,
    total: Option<u64>,
    done: u64,
    shown: Option<Instant>,
}

impl Progress {
    fn new(name: &str, total: Option<u64>) -> Self {
        Self {
            name: name.to_owned(),
            total,
            done: 0,
            shown: io::stderr().is_terminal().then(Instant::now),
        }
    }

    fn add(&mut self, bytes: usize) {
        self.done += bytes as u64;
        let Some(shown) = &mut self.shown else {
            return;
        };
        if shown.elapsed() < Duration::from_millis(100) {
            return;
        }
        *shown = Instant::now();
        // Holes are in the size but are not copied: it may end early.
        let total = self
            .total
            .filter(|total| *total >= self.done)
            .map(|total| format!(" of {}", Size(total)))
            .unwrap_or_default();
        eprint!("\r\x1b[K  {}  {}{total}", self.name, Size(self.done));
        let _ = io::stderr().flush();
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if self.shown.is_some() {
            eprint!("\r\x1b[K");
        }
    }
}

/// A tar that counts what is read from it.
struct Metered<R> {
    tar: R,
    progress: Progress,
}

impl<R: Read> Read for Metered<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.tar.read(buffer)?;
        self.progress.add(read);
        Ok(read)
    }
}

#[cfg(test)]
mod tests;
