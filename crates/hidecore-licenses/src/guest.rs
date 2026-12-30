//! The guest: its kernel, and every file of its base image.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use hidecore_core::licenses::{FILE, Part, Program};

use crate::cache::texts_in;
use crate::known::Linked;
use crate::{Gathered, alpine, crates, go, texts};

#[derive(clap::Args)]
pub struct Args {
    /// The base image's files.
    root: PathBuf,
    /// The kernel's version, patches and options: `guest/kernel`.
    #[arg(long)]
    kernel: PathBuf,
    /// The kernel's build script, which its sources go with.
    #[arg(long)]
    kernel_script: PathBuf,
    /// Alpine's release, as in `guest/versions`.
    #[arg(long)]
    alpine: String,
    /// Docker's.
    #[arg(long)]
    docker: String,
    /// The sources of what gives X11 programs windows, as `guest/build-x11.sh` left them.
    #[arg(long)]
    x11: PathBuf,
    /// The target the agent was built for.
    #[arg(long)]
    target: String,
    /// The folder that gets the list.
    #[arg(long)]
    out: PathBuf,
}

pub fn gather(gathered: &mut Gathered, args: &Args) -> io::Result<PathBuf> {
    if gathered.known.docker != args.docker {
        let known = gathered.known.docker.clone();
        gathered.problem(format!(
            "known.toml is for Docker {known} and this is {}: look again at what is inside its \
             static programs",
            args.docker
        ));
    }
    kernel(gathered, args)?;
    let ours = ["hidecore-guest", "hidecore-compositor"];
    crates::gather(gathered, &ours, &[&args.target])?;
    // It is listed by `known.toml`, with the libraries of C.
    let satellite = "xwayland-satellite";
    let sources = args.x11.join(satellite);
    crates::gather_of(gathered, Part::Vm, &sources, &[satellite], &[&args.target])?;
    let database = fs::read_to_string(args.root.join("lib/apk/db/installed"))?;
    let packages = alpine::packages(&database);
    let index = alpine::index(gathered, &args.alpine)?;
    alpine::gather(gathered, &packages, &index, &args.alpine)?;

    // Now every file must be somebody's.
    let owned = alpine::owned(&packages);
    let mut inside = BTreeMap::<String, Vec<String>>::new();
    let linked = gathered.known.linked.clone();
    for file in files(&args.root)? {
        let name = file.strip_prefix(&args.root).expect("inside it");
        let text = name.to_string_lossy().into_owned();
        let program = text.rsplit('/').next().unwrap_or(&text).to_owned();
        let libraries: Vec<_> = linked
            .iter()
            .filter(|one| one.files.contains(&program))
            .collect();
        for library in &libraries {
            inside
                .entry(library.name.clone())
                .or_default()
                .push(program.clone());
        }
        let ours = gathered
            .known
            .ours
            .iter()
            .any(|one| text == *one || one.ends_with('/') && text.starts_with(one));
        if owned.contains(name) || ours {
            continue;
        }
        let replaceable = libraries.iter().any(|one| one.license.contains("LGPL"));
        match go::gather(gathered, &file, replaceable)? {
            Some(true) if libraries.is_empty() => gathered.problem(format!(
                "{text}: static, with C code, and known.toml says nothing of its libraries"
            )),
            Some(_) => {}
            None if libraries.is_empty() => {
                gathered.problem(format!("{text}: in the base image, and nobody's"));
            }
            None => {}
        }
    }
    for library in &linked {
        if inside.contains_key(&library.name) {
            self::library(gathered, library, &index, &args.alpine)?;
        } else {
            let files = library.files.join(", ");
            gathered.problem(format!(
                "known.toml: {} is in none of {files}",
                library.name
            ));
        }
    }
    Ok(args.out.join(FILE))
}

/// Every file that has content of its own.
pub fn files(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            files.extend(self::files(&entry.path())?);
        } else if kind.is_file() {
            files.push(entry.path());
        }
    }
    files.sort();
    Ok(files)
}

/// What the list calls it.
pub const KERNEL: &str = "Linux";

fn kernel(gathered: &mut Gathered, args: &Args) -> io::Result<()> {
    let version = fs::read_to_string(args.kernel.join("version"))?;
    let version = version.trim();
    let major = version.split('.').next().unwrap_or_default();
    let from = format!("https://cdn.kernel.org/pub/linux/kernel/v{major}.x");
    let name = format!("linux-{version}.tar.xz");
    let sums = format!("kernel/sha256sums-{version}.asc");
    let sums = gathered
        .cache
        .get(&format!("{from}/sha256sums.asc"), &sums)?;
    let sums = fs::read_to_string(sums)?;
    let end = format!("  {name}");
    let sum = sums.lines().find_map(|line| line.strip_suffix(&end));
    let sum = sum.ok_or_else(|| io::Error::other(format!("no checksum of {name}")))?;
    let source =
        gathered
            .cache
            .get_checked(&format!("{from}/{name}"), &format!("kernel/{name}"), sum)?;
    gathered.source(&source, "linux", &name)?;
    gathered.source(&args.kernel_script, "linux", "build-kernel.sh")?;
    for file in files(&args.kernel)? {
        let name = file.strip_prefix(&args.kernel).expect("inside it");
        let folder = Path::new("linux/kernel").join(name.parent().expect("a file's folder"));
        let name = name
            .file_name()
            .expect("a file has a name")
            .to_string_lossy();
        gathered.source(&file, &folder.to_string_lossy(), &name)?;
    }
    // COPYING only points at the texts, which are deeper than others'.
    let license = "GPL-2.0-only WITH Linux-syscall-note";
    let mut texts = texts_in(&source)?;
    let parsed = texts::parse(license).map_err(io::Error::other)?;
    texts.extend(texts::canonical(&parsed));
    let program = Program {
        part: Part::Vm,
        name: KERNEL.to_owned(),
        version: format!("{version}, with hideCore's patches"),
        license: license.to_owned(),
        from: "https://www.kernel.org".to_owned(),
        sources: false,
        texts: Vec::new(),
    };
    gathered.add(program, texts);
    Ok(())
}

/// A library that is inside static programs.
pub fn library(
    gathered: &mut Gathered,
    library: &Linked,
    index: &alpine::Index,
    release: &str,
) -> io::Result<()> {
    if library.alpine {
        let package = index.iter().find(|(_, one)| one.name == library.name);
        let Some((_, package)) = package else {
            gathered.problem(format!("Alpine {release} has no {}", library.name));
            return Ok(());
        };
        return alpine::gather(gathered, std::slice::from_ref(package), index, release);
    }
    let folder = format!("linked/{}-{}", library.name, library.version);
    let mut found = Vec::new();
    for (index, source) in library.sources.iter().enumerate() {
        let name = source.url.rsplit('/').next().unwrap_or(&source.url);
        let kept = format!("linked/{name}");
        let file = gathered
            .cache
            .get_checked(&source.url, &kept, &source.sha256)?;
        if index == 0 {
            found = texts_in(&file)?;
        }
        // Whatever its own license is: who replaces the LGPL ones needs the
        // rest of the program too.
        gathered.source(&file, &folder, name)?;
    }
    for patch in &library.patches {
        let name = patch.file_name().expect("a file has a name");
        gathered.source(patch, &folder, &name.to_string_lossy())?;
    }
    let mut version = library.version.clone();
    if !library.patches.is_empty() {
        version.push_str(", with hideCore's patch");
    }
    let program = Program {
        part: Part::Vm,
        name: library.name.clone(),
        version,
        license: library.license.clone(),
        from: library.from.clone(),
        sources: false,
        texts: Vec::new(),
    };
    gathered.add(program, found);
    Ok(())
}
