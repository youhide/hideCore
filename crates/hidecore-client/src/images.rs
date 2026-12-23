//! Docker's images: their names, and the way to and from registries and files.
//!
//! A registry is Docker's own command line's to talk to ([`command_line`]): it has the
//! user's logins, which are never read here.

use std::collections::BTreeSet;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::command_line;
use crate::containers;
use crate::docker::{Engine, Payload, text};
use crate::model::{Image, array};
use crate::show::Size;
use crate::work::{Part, Worker};

/// Between two words about how much of a file is written.
const TELL: Duration = Duration::from_millis(200);

/// The name of an image, as `ghcr.io/ana/shop:1`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    /// `None` for Docker Hub.
    registry: Option<String>,
    repository: String,
    tag: Option<String>,
    /// `sha256:…`, which names one image for ever.
    digest: Option<String>,
}

impl Name {
    /// From what the user wrote. The error is a sentence.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("It needs a name, such as shop:1.".into());
        }
        let wrong = || format!("“{text}” is not the name of an image, such as shop:1.");
        let (name, digest) = match text.split_once('@') {
            Some((name, digest)) => (name, Some(digest)),
            None => (text, None),
        };
        // A colon before a slash is that of a registry's port.
        let (name, tag) = match name.rsplit_once(':') {
            Some((name, tag)) if !tag.contains('/') => (name, Some(tag)),
            _ => (name, None),
        };
        let (registry, repository) = match name.split_once('/') {
            Some((first, rest)) if first.contains(['.', ':']) || first == "localhost" => {
                (Some(first), rest)
            }
            _ => (None, name),
        };
        if repository.contains(|c: char| c.is_ascii_uppercase()) {
            return Err(format!("“{repository}” may only have small letters."));
        }
        let is_plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
        let is_part = |part: &str| {
            part.starts_with(is_plain)
                && part.ends_with(is_plain)
                && part.chars().all(|c| is_plain(c) || "._-".contains(c))
        };
        let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let is_tag = |tag: &str| {
            tag.len() <= 128
                && tag.starts_with(is_word)
                && tag.chars().all(|c| is_word(c) || ".-".contains(c))
        };
        let is_digest = |digest: &str| {
            let rest = digest.strip_prefix("sha256:");
            rest.is_some_and(|rest| {
                rest.len() == 64 && rest.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
        };
        let is_host = |host: &str| {
            let of_host = |c: char| c.is_ascii_alphanumeric() || ".-:[]".contains(c);
            !host.starts_with('-') && host.chars().all(of_host)
        };
        let fits = repository.split('/').all(is_part)
            && tag.is_none_or(is_tag)
            && digest.is_none_or(is_digest)
            && registry.is_none_or(is_host);
        if !fits {
            return Err(wrong());
        }
        let hub = ["docker.io", "index.docker.io"];
        let registry = registry.filter(|registry| !hub.contains(registry));
        let official = repository.strip_prefix("library/");
        let repository = official
            .filter(|rest| registry.is_none() && !rest.contains('/'))
            .unwrap_or(repository);
        Ok(Self {
            registry: registry.map(str::to_owned),
            repository: repository.to_owned(),
            tag: tag.map(str::to_owned),
            digest: digest.map(str::to_owned),
        })
    }

    /// Whether it names one image for ever, and never another.
    pub fn is_fixed(&self) -> bool {
        self.digest.is_some()
    }

    /// The registry it is in, as people call it.
    pub fn registry(&self) -> &str {
        self.registry.as_deref().unwrap_or("Docker Hub")
    }

    /// Whether Docker Hub has it only for its own images: without a user before it.
    pub fn is_official(&self) -> bool {
        self.registry.is_none() && !self.repository.contains('/')
    }

    /// Without the tag, as Docker wants it to give one.
    fn untagged(&self) -> String {
        match &self.registry {
            Some(registry) => format!("{registry}/{}", self.repository),
            None => self.repository.clone(),
        }
    }

    fn tag(&self) -> &str {
        self.tag.as_deref().unwrap_or("latest")
    }

    /// Whether `image` has it.
    pub fn is_of(&self, image: &Image) -> bool {
        let name = self.to_string();
        image.tags.contains(&name)
    }

    /// The image that has it here.
    pub fn holder<'a>(&self, images: &'a [Image]) -> Option<&'a Image> {
        images.iter().find(|image| self.is_of(image))
    }
}

/// As Docker lists it: short, and always with a tag or a digest.
impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.untagged())?;
        if self.tag.is_some() || self.digest.is_none() {
            write!(f, ":{}", self.tag())?;
        }
        match &self.digest {
            Some(digest) => write!(f, "@{digest}"),
            None => Ok(()),
        }
    }
}

/// Gives an image one more name. Another image that has it loses it, and stays.
pub fn tag(engine: &Engine, id: &str, name: &Name) -> io::Result<()> {
    let query = [("repo", &*name.untagged()), ("tag", name.tag())];
    let path = format!("/images/{id}/tag");
    engine.post(&path, &query, Payload::Nothing).map(drop)
}

/// Pulls `name` again, for the processor that the image `id` is for.
pub fn pull_again(
    engine: &Engine,
    socket: &Path,
    id: &str,
    name: &str,
    worker: &Worker,
) -> io::Result<()> {
    let image = engine.get(&format!("/images/{id}/json"), &[])?;
    let platform = platform(&image);
    containers::pull(engine, socket, name, platform.as_deref(), worker)
}

/// `linux/arm64/v8`. `None` for an image that does not say.
fn platform(image: &Value) -> Option<String> {
    let parts = ["Os", "Architecture", "Variant"].map(|key| text(&image[key]));
    let [os, architecture, _] = &parts;
    if os.is_empty() || architecture.is_empty() {
        return None;
    }
    let said = parts.iter().filter(|part| !part.is_empty());
    Some(said.map(String::as_str).collect::<Vec<_>>().join("/"))
}

/// Sends an image to the registry its name says, for whoever may read it there. It gets
/// the name here first, if it does not have it.
pub fn push(
    engine: &Engine,
    socket: &Path,
    id: &str,
    name: &Name,
    worker: &Worker,
) -> io::Result<()> {
    worker.step(format!("Pushing to {}", name.registry()));
    let image = engine.get(&format!("/images/{id}/json"), &[])?;
    let text = name.to_string();
    let own = array(&image["RepoTags"]);
    if !own.iter().any(|tag| tag.as_str() == Some(&text)) {
        tag(engine, id, name)?;
    }
    let layers = Mutex::new(Layers::default());
    let mut command = command_line::docker(socket);
    let pushed = worker.run_heard(command.args(["push", "--", &text]), |line| {
        let mut layers = layers.lock().expect("never poisoned");
        let is_news = layers.take(&line.text);
        if let Some(part) = layers.part() {
            worker.part(part);
        }
        is_news
    });
    pushed.map_err(|error| match error.to_string() {
        why if containers::wants_login(&why) => io::Error::other(format!(
            "{why}. Docker has no login for {}, or one that may not push there",
            name.registry()
        )),
        _ => error,
    })
}

/// The layers of a push, as Docker's command line tells of them where no terminal is.
#[derive(Default)]
struct Layers {
    all: BTreeSet<String>,
    there: BTreeSet<String>,
}

impl Layers {
    /// Whether the line says more than that a layer waits, which it does again and again.
    fn take(&mut self, line: &str) -> bool {
        let Some((id, state)) = line.trim().split_once(": ") else {
            return true;
        };
        if id.len() != 12 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return true;
        }
        self.all.insert(id.to_owned());
        let is_there =
            state == "Pushed" || state.ends_with("lready exists") || state.starts_with("Mounted");
        if is_there {
            self.there.insert(id.to_owned());
        }
        is_there
    }

    fn part(&self) -> Option<Part> {
        (!self.all.is_empty()).then_some(Part::Items {
            done: self.there.len() as u64,
            total: self.all.len() as u64,
        })
    }
}

/// A file under another name until it is whole. Dropped before, nothing of it stays.
struct Partial {
    file: File,
    path: Option<PathBuf>,
    to: PathBuf,
}

impl Partial {
    fn new(to: &Path) -> io::Result<Self> {
        let mut name = to.file_name().unwrap_or_default().to_owned();
        name.push(format!(".{}.partial", std::process::id()));
        let path = to.with_file_name(name);
        Ok(Self {
            file: File::create_new(&path)?,
            path: Some(path),
            to: to.to_path_buf(),
        })
    }

    fn finish(mut self) -> io::Result<()> {
        self.file.sync_all()?;
        if let Some(path) = &self.path {
            fs::rename(path, &self.to)?;
        }
        self.path = None;
        Ok(())
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            let _ = fs::remove_file(path);
        }
    }
}

/// Saves an image to a file that [`load`] and other engines read, with these names, or
/// by its ID alone. Until it is whole, nothing is at `to` that was not there before.
pub fn save(engine: &Engine, names: &[String], to: &Path, worker: &Worker) -> io::Result<()> {
    worker.step("Writing");
    let query: Vec<_> = names.iter().map(|name| ("names", name.as_str())).collect();
    let mut image = engine.stream("GET", "/images/get", &query, Payload::Nothing)?;
    worker.hold(image.stopper()?)?;
    let mut partial = Partial::new(to)?;
    let (mut buffer, mut written) = (vec![0; 256 * 1024], 0);
    let mut told = Instant::now();
    loop {
        let read = match image.read(&mut buffer) {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if read == 0 {
            break;
        }
        partial.file.write_all(&buffer[..read])?;
        written += read as u64;
        // How much it will be, nobody knows.
        if told.elapsed() >= TELL {
            told = Instant::now();
            worker.step(format!("{} written", Size(written)));
        }
    }
    // A connection that a stop cut may look like the end of the answer.
    if worker.is_stopped() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    partial.finish()?;
    worker.say(format!("Saved {}, {}", to.display(), Size(written)));
    Ok(())
}

/// A file on its way to Docker.
struct Sending<'a> {
    file: File,
    done: u64,
    total: u64,
    worker: &'a Worker,
}

impl Read for Sending<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.worker.is_stopped() {
            // Not `Interrupted`, after which one reads again.
            return Err(io::Error::other("stopped"));
        }
        let read = self.file.read(buffer)?;
        self.done += read as u64;
        self.worker.part(Part::Bytes {
            done: self.done.min(self.total),
            total: self.total,
        });
        Ok(read)
    }
}

/// Loads the images of a file, which gives them the names that are in it.
pub fn load(engine: &Engine, from: &Path, worker: &Worker) -> io::Result<()> {
    let file = File::open(from)?;
    let total = file.metadata()?.len();
    worker.step("Reading");
    let mut sending = Sending {
        file,
        done: 0,
        total,
        worker,
    };
    let query = [("quiet", "1")];
    let answer = engine.send(
        "/images/load",
        &query,
        Payload::Tar(&mut sending),
        |stopper| worker.hold(stopper),
    )?;
    worker.follow_held(answer)
}

/// What a file says is in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Contents {
    /// The names its images get.
    names: BTreeSet<String>,
    /// What Docker may have those images under.
    ids: BTreeSet<String>,
}

impl Contents {
    /// The names that another image has here, and would lose.
    pub fn taken(&self, images: &[Image]) -> Vec<String> {
        let others = images.iter().filter(|image| !self.ids.contains(&image.id));
        let names = others.flat_map(|image| &image.tags);
        names
            .filter(|name| self.names.contains(*name))
            .cloned()
            .collect()
    }
}

/// Looks into a file that [`load`] would read, without unpacking it. `None` for one that
/// does not say, such as one that is compressed.
pub fn contents(from: &Path) -> io::Result<Option<Contents>> {
    read_contents(File::open(from)?)
}

fn read_contents(mut tar: impl Read + Seek) -> io::Result<Option<Contents>> {
    const BLOCK: u64 = 512;
    /// Such a list is small. This is no reason to read more.
    const MOST: u64 = 16 << 20;
    let mut contents = Contents::default();
    let mut found = false;
    let mut header = [0; BLOCK as usize];
    loop {
        match tar.read_exact(&mut header) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
            read => read?,
        }
        if header.iter().all(|byte| *byte == 0) {
            break;
        }
        let Some((name, size)) = entry(&header) else {
            return Ok(None);
        };
        let next = tar.stream_position()? + size.next_multiple_of(BLOCK);
        if matches!(&*name, "manifest.json" | "index.json") && size <= MOST {
            let mut text = Vec::new();
            (&mut tar).take(size).read_to_end(&mut text)?;
            if let Ok(value) = serde_json::from_slice::<Value>(&text) {
                contents.take(&value);
                found = true;
            }
        }
        tar.seek(SeekFrom::Start(next))?;
    }
    Ok(found.then_some(contents))
}

/// The name and the size of what follows the header of a tar, if it is one.
fn entry(header: &[u8; 512]) -> Option<(String, u64)> {
    let field = |from: usize, to: usize| {
        let text = header[from..to].split(|byte| *byte == 0).next();
        String::from_utf8_lossy(text.unwrap_or_default())
            .trim()
            .to_owned()
    };
    let octal = |text: String| u64::from_str_radix(&text, 8).ok();
    // The sum is of the header with spaces in its own place.
    let sum = octal(field(148, 156))?;
    let bytes = header.iter().enumerate();
    let spaced = bytes.map(|(at, byte)| match at {
        148..156 => u64::from(b' '),
        _ => u64::from(*byte),
    });
    if spaced.sum::<u64>() != sum {
        return None;
    }
    // From 8 GiB on it is not in digits any more.
    let size = if header[124] & 0x80 != 0 {
        u64::from_be_bytes(header[128..136].try_into().expect("eight bytes"))
    } else {
        octal(field(124, 136))?
    };
    // Room for all that is added to it.
    let size = Some(size).filter(|size| *size < 1 << 60)?;
    Some((field(0, 100).trim_start_matches("./").to_owned(), size))
}

impl Contents {
    fn take(&mut self, value: &Value) {
        let mut name = |text: &Value| {
            if let Some(Ok(name)) = text.as_str().map(Name::parse) {
                self.names.insert(name.to_string());
            }
        };
        // Docker's own list.
        for image in array(value) {
            array(&image["RepoTags"]).iter().for_each(&mut name);
        }
        for manifest in array(&value["manifests"]) {
            name(&manifest["annotations"]["io.containerd.image.name"]);
        }
        let digests = array(&value["manifests"]).iter();
        self.ids
            .extend(digests.map(|manifest| text(&manifest["digest"])));
        // `blobs/sha256/<ID>`, or `<ID>.json` in older ones.
        self.ids.extend(array(value).iter().map(|image| {
            let config = text(&image["Config"]);
            let config = config.trim_end_matches(".json");
            let id = config.rsplit('/').next().unwrap_or_default();
            format!("sha256:{id}")
        }));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn names_are_read_as_docker_reads_them() {
        let name = |text: &str| Name::parse(text).unwrap();
        for (text, short, registry) in [
            ("nginx", "nginx:latest", "Docker Hub"),
            ("docker.io/library/nginx:1", "nginx:1", "Docker Hub"),
            (" ana/shop ", "ana/shop:latest", "Docker Hub"),
            ("ghcr.io/ana/shop:v1.2", "ghcr.io/ana/shop:v1.2", "ghcr.io"),
            (
                "localhost:5000/shop",
                "localhost:5000/shop:latest",
                "localhost:5000",
            ),
            (
                "localhost/library/shop:1",
                "localhost/library/shop:1",
                "localhost",
            ),
        ] {
            assert_eq!(name(text).to_string(), short);
            assert_eq!(name(text).registry(), registry, "{text}");
        }
        assert!(name("shop:1").is_official() && !name("ana/shop").is_official());
        assert!(!name("ghcr.io/shop").is_official());
        let digest = format!("nginx@sha256:{}", "a1".repeat(32));
        assert_eq!(name(&digest).to_string(), digest);
        assert!(name(&digest).is_fixed());
        for wrong in [
            "",
            "--all",
            "a b",
            "shop:",
            "shop:-1",
            "ana//shop",
            "Shop",
            "/shop",
            "shop@1",
            "-x.io/shop",
        ] {
            assert!(Name::parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_push_is_counted_by_its_layers() {
        let mut layers = Layers::default();
        assert!(layers.take("The push refers to repository [localhost:5055/ana/shop]"));
        assert_eq!(layers.part(), None);
        for _ in 0..2 {
            assert!(!layers.take("76d20de2a91d: Waiting"));
            assert!(!layers.take("69520980d671: Preparing"));
        }
        assert!(layers.take("76d20de2a91d: Layer already exists"));
        assert_eq!(layers.part(), Some(Part::Items { done: 1, total: 2 }));
        assert!(layers.take("69520980d671: Pushed"));
        assert!(layers.take("1: digest: sha256:ee5c size: 855"));
        assert_eq!(layers.part(), Some(Part::Items { done: 2, total: 2 }));
    }

    #[test]
    fn the_processor_of_an_image() {
        let arm = json!({ "Os": "linux", "Architecture": "arm64", "Variant": "v8" });
        assert_eq!(platform(&arm).as_deref(), Some("linux/arm64/v8"));
        let intel = json!({ "Os": "linux", "Architecture": "amd64", "Variant": "" });
        assert_eq!(platform(&intel).as_deref(), Some("linux/amd64"));
        assert_eq!(platform(&json!({ "Architecture": "" })), None);
    }

    /// A tar with these files.
    fn tar(files: &[(&str, &str)]) -> Vec<u8> {
        let mut tar = Vec::new();
        for (name, text) in files {
            let mut header = [0; 512];
            header[..name.len()].copy_from_slice(name.as_bytes());
            header[124..135].copy_from_slice(format!("{:011o}", text.len()).as_bytes());
            header[148..156].fill(b' ');
            let sum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
            header[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
            tar.extend(header);
            tar.extend(text.bytes());
            tar.resize(tar.len().next_multiple_of(512), 0);
        }
        tar.extend([0; 1024]);
        tar
    }

    #[test]
    fn a_file_says_whose_names_it_takes() {
        let manifest = r#"[{"Config":"blobs/sha256/c1","RepoTags":["shop:1","shop:2"]},
                           {"Config":"old.json","RepoTags":null}]"#;
        let index = r#"{"manifests":[{"digest":"sha256:m1","annotations":
                        {"io.containerd.image.name":"docker.io/library/shop:3"}}]}"#;
        let layer = "x".repeat(700);
        let files = [
            ("blobs/sha256/l1", layer.as_str()),
            ("index.json", index),
            ("manifest.json", manifest),
        ];
        let found = read_contents(io::Cursor::new(tar(&files)))
            .unwrap()
            .unwrap();
        let image = |id: &str, tags: &[&str]| Image {
            id: id.into(),
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            size: 0,
            created: 0,
            labels: Default::default(),
        };
        let here = [
            image("sha256:m1", &["shop:1"]),
            image("sha256:other", &["shop:2", "shop:9"]),
            image("sha256:another", &["shop:3"]),
        ];
        assert_eq!(found.taken(&here), ["shop:2", "shop:3"]);

        let none = |bytes: Vec<u8>| read_contents(io::Cursor::new(bytes)).unwrap();
        assert_eq!(none(b"\x1f\x8bcompressed".repeat(100)), None);
        assert_eq!(none(tar(&[("a", "b")])), None);
        assert_eq!(none(Vec::new()), None);
    }

    #[test]
    fn half_a_file_never_has_the_name_that_was_asked_for() {
        let folder = tempfile::tempdir().unwrap();
        let to = folder.path().join("shop.tar");
        let names = || {
            let entries = fs::read_dir(folder.path()).unwrap();
            entries.count()
        };
        fs::write(&to, "the one before").unwrap();
        let mut partial = Partial::new(&to).unwrap();
        partial.file.write_all(b"half").unwrap();
        assert_eq!(names(), 2);
        drop(partial);
        assert_eq!(names(), 1);
        assert_eq!(fs::read_to_string(&to).unwrap(), "the one before");

        let mut partial = Partial::new(&to).unwrap();
        partial.file.write_all(b"whole").unwrap();
        partial.finish().unwrap();
        assert_eq!(names(), 1);
        assert_eq!(fs::read_to_string(&to).unwrap(), "whole");
    }
}
