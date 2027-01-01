//! The Rust crates in our own programs, as Cargo resolves them for each
//! target, and Rust's own library.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use hidecore_core::licenses::{Part, Program};
use serde::Deserialize;

use crate::cache::output;
use crate::{Gathered, texts};

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_root: PathBuf,
}

/// `Cargo.lock`, for its checksums.
#[derive(Deserialize)]
struct Lock {
    package: Vec<Locked>,
}

#[derive(Deserialize)]
struct Locked {
    name: String,
    version: String,
    checksum: Option<String>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    version: String,
    license: Option<String>,
    license_file: Option<PathBuf>,
    /// `None`: one of ours, or a copy in `vendor/`.
    source: Option<String>,
    manifest_path: PathBuf,
}

/// Lists what is linked into `programs` for each of `targets`.
pub fn gather(gathered: &mut Gathered, programs: &[&str], targets: &[&str]) -> io::Result<()> {
    gather_of(gathered, Part::HideCore, Path::new("."), programs, targets)?;
    rust(gathered)
}

/// The same for programs whose sources are in `folder`, which are not listed themselves.
pub fn gather_of(
    gathered: &mut Gathered,
    part: Part,
    folder: &Path,
    programs: &[&str],
    targets: &[&str],
) -> io::Result<()> {
    let mut linked = BTreeSet::new();
    for target in targets {
        let mut cargo = Command::new("cargo");
        cargo.current_dir(folder);
        // Not what only runs while they are built.
        cargo.args(["tree", "--locked", "--edges", "normal,no-proc-macro"]);
        cargo.args(["--prefix", "none", "--format", "{p}", "--target", target]);
        for program in programs {
            cargo.args(["-p", program]);
        }
        let tree = output(&mut cargo)?;
        for line in String::from_utf8_lossy(&tree).lines() {
            let mut words = line.split(' ');
            if let (Some(name), Some(version)) = (words.next(), words.next()) {
                linked.insert((name.to_owned(), version.trim_start_matches('v').to_owned()));
            }
        }
    }
    let mut cargo = Command::new("cargo");
    cargo.current_dir(folder);
    cargo.args(["metadata", "--locked", "--format-version", "1"]);
    let metadata = output(&mut cargo)?;
    let metadata: Metadata = serde_json::from_slice(&metadata).map_err(io::Error::other)?;
    let lock = fs::read_to_string(metadata.workspace_root.join("Cargo.lock"))?;
    let lock: Lock = toml::from_str(&lock).map_err(io::Error::other)?;
    let packages: BTreeMap<_, _> = metadata
        .packages
        .into_iter()
        .map(|package| ((package.name.clone(), package.version.clone()), package))
        .collect();
    for id in linked {
        match packages.get(&id) {
            Some(package) if package.source.is_some() || is_vendored(package) => {
                one(gathered, part, package, &lock)?
            }
            Some(_) => {}
            None => gathered.problem(format!(
                "the crate {} {} is not in Cargo's list",
                id.0, id.1
            )),
        }
    }
    Ok(())
}

/// Whether it is someone else's crate that we keep a changed copy of.
fn is_vendored(package: &Package) -> bool {
    !package.name.starts_with("hidecore")
}

fn one(gathered: &mut Gathered, part: Part, package: &Package, lock: &Lock) -> io::Result<()> {
    let (name, version) = (&package.name, &package.version);
    let folder = package
        .manifest_path
        .parent()
        .expect("a manifest is in a folder");
    let mut found = texts_of(folder)?;
    if let Some(file) = &package.license_file {
        let text = texts::clean(&fs::read(folder.join(file))?);
        if !found.contains(&text) {
            found.push(text);
        }
    }
    let license = match &package.license {
        // As it was written before there were expressions.
        Some(license) => license.replace(" / ", "/").replace('/', " OR "),
        None => found
            .iter()
            .find_map(|text| gathered.texts.identify(text))
            .unwrap_or_default(),
    };
    if let Ok(parsed) = texts::parse(&license) {
        if !texts::fits_ours(&parsed) {
            gathered.problem(format!(
                "the crate {name} {version} is {license}, which does not go into our programs"
            ));
        }
        if texts::asks_for_sources(&parsed) {
            let file = format!("{name}-{version}.crate");
            let url = format!("https://static.crates.io/crates/{name}/{file}");
            let locked = lock
                .package
                .iter()
                .find(|one| (&one.name, &one.version) == (name, version));
            let sum = locked.and_then(|one| one.checksum.as_deref());
            let sum = sum.ok_or_else(|| {
                io::Error::other(format!("no checksum of the crate {name} {version}"))
            })?;
            let kept = format!("crates/{file}");
            let source = gathered.cache.get_checked(&url, &kept, sum)?;
            gathered.source(&source, "crates", &file)?;
        }
    }
    let program = Program {
        part,
        name: name.clone(),
        version: version.clone(),
        license,
        from: format!("https://crates.io/crates/{name}/{version}"),
        sources: false,
        texts: Vec::new(),
    };
    gathered.add(program, found);
    Ok(())
}

/// The license texts at the top of a folder, in the order of their names.
fn texts_of(folder: &Path) -> io::Result<Vec<String>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if texts::is_license(&name) && entry.path().is_file() {
            files.push(entry.path());
        }
    }
    files.sort();
    let mut found = Vec::new();
    for file in files {
        let text = texts::clean(&fs::read(file)?);
        if !text.is_empty() && !found.contains(&text) {
            found.push(text);
        }
    }
    Ok(found)
}

/// Rust's standard library is in every program of ours.
fn rust(gathered: &mut Gathered) -> io::Result<()> {
    let version = output(Command::new("rustc").arg("-vV"))?;
    let version = String::from_utf8_lossy(&version).into_owned();
    let version = version
        .lines()
        .find_map(|line| line.strip_prefix("release: "))
        .unwrap_or_default();
    let sysroot = output(Command::new("rustc").args(["--print", "sysroot"]))?;
    let sysroot = PathBuf::from(String::from_utf8_lossy(&sysroot).trim());
    // Rust's own list, a page with the texts of what is in the library too.
    let page = sysroot.join("share/doc/rust/COPYRIGHT-library.html");
    let page = fs::read_to_string(&page).unwrap_or_default();
    let mut texts = Vec::new();
    for block in page.split("<pre>").skip(1) {
        let text = block.split("</pre>").next().unwrap_or_default();
        let text = texts::clean(unescaped(text).as_bytes());
        if !text.is_empty() && !texts.contains(&text) {
            texts.push(text);
        }
    }
    if texts.is_empty() {
        gathered.problem("Rust: its toolchain has no COPYRIGHT-library.html");
    }
    let program = Program {
        part: Part::HideCore,
        name: "Rust standard library".to_owned(),
        version: version.to_owned(),
        license: "MIT OR Apache-2.0".to_owned(),
        from: "https://www.rust-lang.org".to_owned(),
        sources: false,
        texts: Vec::new(),
    };
    gathered.add(program, texts);
    Ok(())
}

fn unescaped(html: &str) -> String {
    let signs = [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&#x27;", "'"),
    ];
    let text = signs
        .iter()
        .fold(html.to_owned(), |text, (from, to)| text.replace(from, to));
    text.replace("&#34;", "\"").replace("&amp;", "&")
}
