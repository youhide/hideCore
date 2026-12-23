//! Copies images and volumes from another Docker engine into hideCore (ADR
//! 0016), between any two engines reached through a socket: what `hidecore
//! migrate` and the app's welcome do.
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
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::context;
use crate::docker::{Engine, Payload, end_input, text};
use crate::model::array;
use crate::show::Size;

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

/// Where Docker's own context `default` leads: on Linux to the Docker that a
/// distribution's or Docker's own packages install.
const DEFAULT: &str = "/var/run/docker.sock";

/// One of the two engines, and what to call it.
pub struct Side {
    pub engine: Engine,
    pub name: String,
}

/// The engines on this machine that hideCore knows, by the name
/// [`find_source`] takes: what to call them, their Docker context, and where
/// they listen in the home folder without one.
const KNOWN: [(&str, &str, &str, &str); 4] = [
    (
        "orbstack",
        "OrbStack",
        "orbstack",
        ".orbstack/run/docker.sock",
    ),
    (
        "docker-desktop",
        "Docker Desktop",
        "desktop-linux",
        ".docker/run/docker.sock",
    ),
    ("colima", "Colima", "colima", ".colima/default/docker.sock"),
    (
        "rancher-desktop",
        "Rancher Desktop",
        "rancher-desktop",
        ".rd/docker.sock",
    ),
];

/// An engine on this machine to copy from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub name: String,
    pub socket: PathBuf,
    /// Whether something listens there.
    pub runs: bool,
    /// Whether it is the one that Docker commands go to, or went to before
    /// hideCore.
    pub used: bool,
}

/// The other engines on this machine: those that run, and the one of the context
/// `used`, which may be closed. That a folder of one is left says nothing: its
/// program may be long gone. `ours` is hideCore's own socket. Asks the engines
/// nothing, which would wake one that sleeps.
pub fn sources(docker_config: &Path, home: &Path, ours: &Path, used: Option<&str>) -> Vec<Source> {
    // The names that people know come before those of contexts.
    let known = KNOWN.iter().map(|(from, ..)| (*from).to_owned());
    let named = context::names(docker_config);
    let named = named
        .into_iter()
        .filter(|name| KNOWN.iter().all(|(_, _, known, _)| known != name));
    let mut places: Vec<_> = known
        .chain(named)
        .filter_map(|from| find_source(&from, docker_config, home).ok())
        .collect();
    let default = PathBuf::from(DEFAULT);
    places.push(("Docker".to_owned(), default.clone()));
    // Several names may lead to one engine, hideCore's own too.
    let real = |socket: &Path| socket.canonicalize().unwrap_or_else(|_| socket.to_owned());
    let used = match used {
        Some(name) => find_source(name, docker_config, home)
            .ok()
            .map(|(_, socket)| real(&socket)),
        // A computer may never have had one there.
        None => listens(&default).then(|| real(&default)),
    };
    let mut seen = BTreeSet::from([real(ours)]);
    places
        .into_iter()
        .filter(|(_, socket)| seen.insert(real(socket)))
        .map(|(name, socket)| Source {
            name,
            runs: listens(&socket),
            used: used.as_ref() == Some(&real(&socket)),
            socket,
        })
        .filter(|source| source.runs || source.used)
        .collect()
}

#[cfg(unix)]
fn listens(socket: &Path) -> bool {
    std::os::unix::net::UnixStream::connect(socket).is_ok()
}

/// hideCore reaches no engine there yet.
#[cfg(not(unix))]
fn listens(_: &Path) -> bool {
    false
}

/// Bytes free on the disk that has `path`. `None` where nobody says.
#[cfg(unix)]
pub fn free_space(path: &Path) -> Option<u64> {
    let disk = rustix::fs::statvfs(path).ok()?;
    disk.f_bavail.checked_mul(disk.f_frsize)
}

#[cfg(not(unix))]
pub fn free_space(_: &Path) -> Option<u64> {
    None
}

/// Where the engine called `from` listens: an engine hideCore knows, or any
/// Docker context's name.
pub fn find_source(from: &str, docker_config: &Path, home: &Path) -> io::Result<(String, PathBuf)> {
    let known = KNOWN.iter().find(|(known, ..)| *known == from);
    let (name, context, usual) = match known {
        Some((_, name, context, usual)) => (*name, *context, Some(*usual)),
        None => (from, from, None),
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
        (None, None) if from == "default" => {
            return Ok(("Docker".to_owned(), PathBuf::from(DEFAULT)));
        }
        (None, None) => {
            return Err(io::Error::other(format!(
                "no engine called {from}: `docker context ls` lists the names"
            )));
        }
    };
    Ok((name.to_owned(), socket))
}

impl Side {
    pub fn connect(name: &str, socket: &Path) -> io::Result<Self> {
        let engine = Engine::connect(socket).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
                io::Error::other(format!("{name} is not running: start it, then try again"))
            }
            io::ErrorKind::PermissionDenied if cfg!(target_os = "linux") => {
                io::Error::other(format!(
                    "{name} lets in only root and the group docker. This puts you in it, which \
                     gives you root's rights on this computer: sudo usermod -aG docker $USER. \
                     Then log in again"
                ))
            }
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

/// What happened, or what there is to say before.
#[derive(Clone, Debug, Default)]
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
    /// What failed, and why.
    pub failed: Vec<(Item, String)>,
    /// Whether it was stopped with something left to copy.
    pub stopped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Image,
    Volume,
}

/// Something to copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub kind: Kind,
    /// An image's tags, or a volume's name.
    pub name: String,
    /// Bytes, holes included. `None` when the source does not say, and for
    /// what has no bytes to copy: another tag, or only a definition.
    pub size: Option<u64>,
}

impl fmt::Display for Item {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.kind {
            Kind::Image => "image",
            Kind::Volume => "volume",
        };
        write!(f, "{kind} {}", self.name)
    }
}

/// How a copy goes.
#[derive(Clone, Debug)]
pub enum Event {
    Begins(Item),
    /// The engine with this name gets the image that copies volumes, before
    /// the first one. It is small, but comes from the internet.
    Prepares(String),
    /// Bytes of it so far.
    At(u64),
    /// Done, with this many bytes.
    Copied(Item, u64),
    Failed(Item, String),
}

/// What there is to copy. Nothing has changed anywhere yet.
#[derive(Debug)]
pub struct Plan {
    images: Vec<(Image, ImageStep)>,
    volumes: Vec<(Volume, VolumeStep)>,
    /// What is not copied, and why.
    pub report: Report,
}

impl Plan {
    /// In the order they are copied.
    pub fn items(&self) -> Vec<Item> {
        let images = self
            .images
            .iter()
            .filter_map(|(image, step)| image_item(image, step));
        let volumes = self
            .volumes
            .iter()
            .filter_map(|(volume, step)| volume_item(volume, step));
        images.chain(volumes).collect()
    }

    /// `22 images and 1 volume`: what there is to copy. `None` for nothing.
    pub fn amounts(&self) -> Option<String> {
        let items = self.items();
        let images = items.iter().filter(|item| item.kind == Kind::Image).count();
        amounts(images, items.len() - images)
    }

    /// The most room the copies take: images share layers, and take less.
    pub fn bytes(&self) -> u64 {
        self.items().iter().filter_map(|item| item.size).sum()
    }

    /// The volumes that running containers write to, each with those: such a
    /// copy may catch a write halfway.
    pub fn in_use(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.volumes
            .iter()
            .filter(|(_, step)| step.copies())
            .filter(|(volume, _)| !volume.used_by.is_empty())
            .map(|(volume, _)| (volume.name.as_str(), volume.used_by.as_slice()))
    }
}

impl VolumeStep {
    fn copies(&self) -> bool {
        matches!(self, Self::Copy | Self::StartOver(_))
    }
}

fn image_item(image: &Image, step: &ImageStep) -> Option<Item> {
    let (tags, size) = match step {
        ImageStep::Copy(tags) => (tags, Some(image.size)),
        ImageStep::Tag(tags) => (tags, None),
        ImageStep::Nothing => return None,
    };
    Some(Item {
        kind: Kind::Image,
        name: tags.join(", "),
        size,
    })
}

fn volume_item(volume: &Volume, step: &VolumeStep) -> Option<Item> {
    if matches!(step, VolumeStep::Exists | VolumeStep::OtherDriver) {
        return None;
    }
    Some(Item {
        kind: Kind::Volume,
        name: volume.name.clone(),
        size: volume.size.filter(|_| step.copies()),
    })
}

/// Finds what `target` lacks. With `anonymous_volumes`, also the volumes that
/// Docker named itself.
pub fn plan(source: &Side, target: &Side, anonymous_volumes: bool) -> io::Result<Plan> {
    let id = source.engine.id()?;
    if id == target.engine.id()? && !id.is_empty() {
        return Err(io::Error::other(format!(
            "{} is {} itself",
            source.name, target.name
        )));
    }
    let mut report = Report::default();
    Ok(Plan {
        images: plan_images(source, target, &mut report)?,
        volumes: plan_volumes(source, target, anonymous_volumes, &mut report)?,
        report,
    })
}

/// Whom to tell how it goes, and whether to stop.
struct Watch<'a> {
    tell: &'a mut dyn FnMut(Event),
    stop: &'a AtomicBool,
}

impl Watch<'_> {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// Copies what the plan says. Setting `stop` ends it soon, and leaves nothing
/// half copied. What fails on its own is in the report, and the rest goes on.
pub fn copy(
    source: &Side,
    target: &Side,
    plan: &Plan,
    stop: &AtomicBool,
    tell: &mut dyn FnMut(Event),
) -> Report {
    let mut report = plan.report.clone();
    let mut watch = Watch { tell, stop };
    for (image, step) in &plan.images {
        let Some(item) = image_item(image, step) else {
            continue;
        };
        if watch.stopped() {
            report.stopped = true;
            break;
        }
        (watch.tell)(Event::Begins(item.clone()));
        let copied = match step {
            ImageStep::Copy(tags) => copy_image(source, target, image, tags, &mut watch),
            ImageStep::Tag(tags) => tag_image(target, image, tags).map(|()| 0),
            ImageStep::Nothing => continue,
        };
        report.add(item, copied, &mut watch);
    }
    // Both engines need the image that copies only if something is copied.
    let mut helpers = None;
    for (volume, step) in &plan.volumes {
        let Some(item) = volume_item(volume, step) else {
            continue;
        };
        if watch.stopped() {
            report.stopped = true;
            break;
        }
        (watch.tell)(Event::Begins(item.clone()));
        let copied = match step {
            VolumeStep::Define => define_volume(target, volume).map(|()| 0),
            VolumeStep::Exists | VolumeStep::OtherDriver => continue,
            VolumeStep::Copy | VolumeStep::StartOver(_) => {
                let stale = match step {
                    VolumeStep::StartOver(containers) => &containers[..],
                    _ => &[],
                };
                match helpers.get_or_insert_with(|| Helpers::fetch(source, target, &mut watch)) {
                    Ok(helpers) => copy_volume(source, target, helpers, volume, stale, &mut watch),
                    Err(error) => Err(io::Error::other(error.to_string())),
                }
            }
        };
        report.add(item, copied, &mut watch);
    }
    if let Some(Ok(helpers)) = helpers {
        helpers.remove(source, target);
    }
    report
}

impl Report {
    fn add(&mut self, item: Item, copied: io::Result<u64>, watch: &mut Watch) {
        match copied {
            Ok(bytes) => {
                match item.kind {
                    Kind::Image => {
                        self.images += 1;
                        self.image_bytes += bytes;
                    }
                    Kind::Volume => {
                        self.volumes += 1;
                        self.volume_bytes += bytes;
                    }
                }
                (watch.tell)(Event::Copied(item, bytes));
            }
            // What was cut short because the user said so did not fail.
            Err(_) if watch.stopped() => self.stopped = true,
            Err(error) => {
                let error = error.to_string();
                self.failed.push((item.clone(), error.clone()));
                (watch.tell)(Event::Failed(item, error));
            }
        }
    }

    /// `22 images and 1 volume`: what was copied. `None` for nothing.
    pub fn copied(&self) -> Option<String> {
        amounts(self.images, self.volumes)
    }

    /// What is not copied and why, a sentence each.
    pub fn left(&self, target: &str) -> Vec<String> {
        let mut left = Vec::new();
        if self.images_there > 0 {
            let images = count(self.images_there, "image");
            left.push(format!("Already in {target}: {images}."));
        }
        if !self.volumes_there.is_empty() {
            left.push(format!(
                "Left as they are, since {target} has volumes with these names: {}. To copy one \
                 again, delete it from {target} first.",
                self.volumes_there.join(", ")
            ));
        }
        if !self.other_images.is_empty() {
            left.push(format!(
                "Left as they are, since these tags are other images in {target}: {}.",
                self.other_images.join(", ")
            ));
        }
        if self.untagged_images > 0 {
            let images = count(self.untagged_images, "image");
            left.push(format!("Not copied: {images} without a tag."));
        }
        if self.anonymous_volumes > 0 {
            let volumes = count(self.anonymous_volumes, "volume");
            left.push(format!("Not copied: {volumes} without a name of its own."));
        }
        if !self.other_drivers.is_empty() {
            left.push(format!(
                "Not copied, since a plugin keeps them: {}.",
                self.other_drivers.join(", ")
            ));
        }
        left
    }
}

fn amounts(images: usize, volumes: usize) -> Option<String> {
    match (images, volumes) {
        (0, 0) => None,
        (images, 0) => Some(count(images, "image")),
        (0, volumes) => Some(count(volumes, "volume")),
        (images, volumes) => Some(format!(
            "{} and {}",
            count(images, "image"),
            count(volumes, "volume")
        )),
    }
}

pub fn count(number: usize, what: &str) -> String {
    format!("{number} {what}{}", if number == 1 { "" } else { "s" })
}

/// How far a whole copy is, from its events.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tally {
    /// What is copied now, and which one it is of how many.
    pub item: Option<Item>,
    pub number: usize,
    pub items: usize,
    /// The engine that gets the image that copies volumes, now.
    prepares: Option<String>,
    /// By the sizes the source said, for a bar: what is copied may be less.
    done: u64,
    now: u64,
    total: u64,
}

impl Tally {
    pub fn of(plan: &Plan) -> Self {
        Self {
            items: plan.items().len(),
            total: plan.bytes(),
            ..Self::default()
        }
    }

    pub fn hear(&mut self, event: Event) {
        match event {
            Event::Begins(item) => {
                self.number += 1;
                self.now = 0;
                self.item = Some(item);
                self.prepares = None;
            }
            Event::Prepares(engine) => self.prepares = Some(engine),
            Event::At(bytes) => {
                self.now = bytes;
                self.prepares = None;
            }
            Event::Copied(item, _) | Event::Failed(item, _) => {
                self.done += item.size.unwrap_or(0);
                self.now = 0;
            }
        }
    }

    /// `3 of 16: volume shop_db, 1.2 GB`: what is copied now.
    pub fn line(&self) -> String {
        let Some(item) = &self.item else {
            return format!("0 of {}", self.items);
        };
        if let Some(engine) = &self.prepares {
            return format!(
                "{} of {}: {engine} downloads what copies volumes",
                self.number, self.items
            );
        }
        let bytes = match self.now {
            0 => String::new(),
            now => format!(", {}", Size(now)),
        };
        format!("{} of {}: {item}{bytes}", self.number, self.items)
    }

    /// From 0 to 1.
    pub fn part(&self) -> f32 {
        let size = self.item.as_ref().and_then(|item| item.size);
        let done = self.done + self.now.min(size.unwrap_or(0));
        match self.total {
            0 => self.number.saturating_sub(1) as f32 / self.items.max(1) as f32,
            total => (done as f64 / total as f64).min(1.) as f32,
        }
    }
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

fn copy_image(
    source: &Side,
    target: &Side,
    image: &Image,
    tags: &[String],
    watch: &mut Watch,
) -> io::Result<u64> {
    let names: Vec<_> = tags.iter().map(|tag| ("names", tag.as_str())).collect();
    let saved = source
        .engine
        .stream("GET", "/images/get", &names, Payload::Nothing)?;
    let mut tar = Metered {
        tar: saved,
        progress: Progress::new(watch),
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
    anonymous_volumes: bool,
    report: &mut Report,
) -> io::Result<Vec<(Volume, VolumeStep)>> {
    let there: BTreeSet<String> = array(&target.engine.get("/volumes", &[])?["Volumes"])
        .iter()
        .map(|volume| text(&volume["Name"]))
        .collect();
    let mut left = left_behind(target)?;
    let mut plan = Vec::new();
    for (volume, anonymous) in volumes(source)? {
        if anonymous && !anonymous_volumes {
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
    fn fetch(source: &Side, target: &Side, watch: &mut Watch) -> io::Result<Self> {
        Ok(Self {
            source: Helper::fetch(source, watch)?,
            target: Helper::fetch(target, watch)?,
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
    fn fetch(side: &Side, watch: &mut Watch) -> io::Result<Self> {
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
        (watch.tell)(Event::Prepares(side.name.clone()));
        let mut errors = Vec::new();
        for (repository, image) in HELPER_REPOSITORIES.iter().zip(named) {
            let query = [("fromImage", *repository), ("tag", HELPER_DIGEST)];
            let pulled =
                side.engine
                    .follow_while("/images/create", &query, Payload::Nothing, || {
                        !watch.stopped()
                    });
            match pulled {
                Ok(()) => {
                    return Ok(Self {
                        image,
                        fetched: true,
                    });
                }
                Err(error) if watch.stopped() => return Err(error),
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
    watch: &mut Watch,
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
            let copied = pipe(
                (source, &reader),
                (target, &writer),
                volume,
                &mut touched,
                watch,
            );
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
    (source, reader): (&Side, &str),
    (target, writer): (&Side, &str),
    volume: &Volume,
    touched: &mut bool,
    watch: &mut Watch,
) -> io::Result<u64> {
    let (output, _) = source.engine.attach(reader, false)?;
    let (messages, input) = target.engine.attach(writer, true)?;
    // Waiting starts before they do, or a quick end would be missed.
    let read_end = wait(&source.engine, reader)?;
    let write_end = wait(&target.engine, writer)?;
    start(&target.engine, writer)?;
    start(&source.engine, reader)?;

    let mut progress = Progress::new(watch);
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
            progress.add(bytes.len())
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

/// Counts the bytes of one copy, tells of them now and then, and ends it when
/// it is to stop.
struct Progress<'a, 'b> {
    watch: &'a mut Watch<'b>,
    done: u64,
    told: Instant,
}

impl<'a, 'b> Progress<'a, 'b> {
    fn new(watch: &'a mut Watch<'b>) -> Self {
        Self {
            watch,
            done: 0,
            told: Instant::now(),
        }
    }

    fn add(&mut self, bytes: usize) -> io::Result<()> {
        if self.watch.stopped() {
            return Err(io::Error::other("stopped"));
        }
        self.done += bytes as u64;
        if self.told.elapsed() >= Duration::from_millis(100) {
            self.told = Instant::now();
            (self.watch.tell)(Event::At(self.done));
        }
        Ok(())
    }
}

/// A tar that counts what is read from it.
struct Metered<'a, 'b, R> {
    tar: R,
    progress: Progress<'a, 'b>,
}

impl<R: Read> Read for Metered<'_, '_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.tar.read(buffer)?;
        self.progress.add(read)?;
        Ok(read)
    }
}

#[cfg(test)]
mod tests;
