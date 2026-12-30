//! Alpine's packages: its database in the base image says what each is, down
//! to the commit of the recipe it was built with. The recipe says where the
//! sources are, and Alpine keeps a copy of all of them.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use hidecore_core::licenses::{Part, Program};

use crate::cache::{check, output, texts_in};
use crate::{Gathered, texts};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub version: String,
    pub license: String,
    pub url: String,
    /// The recipe it comes from, which may make several packages.
    pub origin: String,
    pub commit: String,
    pub files: Vec<String>,
}

/// Reads `lib/apk/db/installed`, or the index of a repository.
pub fn packages(database: &str) -> Vec<Package> {
    let mut packages = Vec::new();
    for block in database.split("\n\n") {
        let mut package = Package::default();
        let mut folder = "";
        for line in block.lines() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            match key {
                "P" => package.name = value.to_owned(),
                "V" => package.version = value.to_owned(),
                "L" => package.license = value.to_owned(),
                "U" => package.url = value.to_owned(),
                "o" => package.origin = value.to_owned(),
                "c" => package.commit = value.to_owned(),
                "F" => folder = value,
                "R" if folder.is_empty() => package.files.push(value.to_owned()),
                "R" => package.files.push(format!("{folder}/{value}")),
                _ => {}
            }
        }
        if !package.name.is_empty() {
            packages.push(package);
        }
    }
    packages
}

/// The packages of a release, each with its repository.
pub type Index = Vec<(&'static str, Package)>;

/// What the repositories have now.
pub fn index(gathered: &Gathered, release: &str) -> io::Result<Index> {
    let mut packages = Vec::new();
    for repository in ["main", "community"] {
        let url = format!(
            "https://dl-cdn.alpinelinux.org/alpine/v{release}/{repository}/x86_64/APKINDEX.tar.gz"
        );
        // Never one of an earlier run: it changes.
        let name = format!("alpine/index-{release}-{repository}.tar.gz");
        let _ = fs::remove_file(gathered.cache.path(&name));
        let file = gathered.cache.get(&url, &name)?;
        let text = output(Command::new("tar").arg("-xOzf").arg(file).arg("APKINDEX"))?;
        for package in self::packages(&String::from_utf8_lossy(&text)) {
            packages.push((repository, package));
        }
    }
    Ok(packages)
}

/// Lists packages, those of one recipe together.
pub fn gather(
    gathered: &mut Gathered,
    packages: &[Package],
    index: &Index,
    release: &str,
) -> io::Result<()> {
    let mut origins = BTreeMap::<_, Vec<&Package>>::new();
    for package in packages {
        let id = (&package.origin, &package.version, &package.commit);
        origins.entry(id).or_default().push(package);
    }
    for ((origin, version, commit), packages) in origins {
        // What its packages here are under, not what the others are.
        let licenses: BTreeSet<_> = packages.iter().map(|one| &*one.license).collect();
        let license = match licenses.iter().collect::<Vec<_>>()[..] {
            [one] => (*one).to_owned(),
            ref several => {
                let several: Vec<_> = several.iter().map(|one| format!("({one})")).collect();
                several.join(" AND ")
            }
        };
        // SPDX's list has no name for it, and takes any that says so.
        let license = license.replace("Public Domain", "LicenseRef-Public-Domain");
        let repository = index.iter().find(|(_, one)| one.origin == *origin);
        let repository = repository.map_or("main", |(repository, _)| repository);
        let recipe = recipe(gathered, repository, origin, commit, release)?;
        let mut found = Vec::new();
        for file in &recipe.sources {
            let name = file.to_string_lossy();
            if [".tar", ".tgz", ".tbz", ".txz"]
                .iter()
                .any(|kind| name.contains(kind))
            {
                for text in texts_in(file)? {
                    if !found.contains(&text) {
                        found.push(text);
                    }
                }
            }
        }
        if texts::parse(&license).is_ok_and(|license| texts::asks_for_sources(&license)) {
            let folder = format!("alpine/{origin}-{version}");
            for file in recipe.files.iter().chain(&recipe.sources) {
                let name = file.file_name().expect("a file has a name");
                gathered.source(file, &folder, &name.to_string_lossy())?;
            }
        }
        let program = Program {
            part: Part::Vm,
            name: origin.clone(),
            version: version.clone(),
            license,
            from: packages[0].url.clone(),
            sources: false,
            texts: Vec::new(),
        };
        gathered.add(program, found);
    }
    Ok(())
}

struct Recipe {
    /// `APKBUILD`, its patches and scripts.
    files: Vec<PathBuf>,
    /// What it downloads.
    sources: Vec<PathBuf>,
}

/// Fetches a recipe as it was at a commit, and its sources, each checked as
/// Alpine's own build checks them.
fn recipe(
    gathered: &Gathered,
    repository: &str,
    origin: &str,
    commit: &str,
    release: &str,
) -> io::Result<Recipe> {
    const GIT: &str = "https://git.alpinelinux.org/aports/plain";
    let kept = format!("alpine/{origin}-{commit}");
    // One after the other: their server refuses who asks for much at once.
    let get = |file: &str| {
        let url = format!("{GIT}/{repository}/{origin}/{file}?id={commit}");
        let name = if file.is_empty() { "index.html" } else { file };
        gathered.cache.get(&url, &format!("{kept}/{name}"))
    };
    // The folder's own page lists what is in it.
    let page = fs::read_to_string(get("")?)?;
    let start = format!("/{repository}/{origin}/");
    let mut files = Vec::new();
    for link in page.split("href='").skip(1) {
        let link = link.split(['\'', '?']).next().unwrap_or_default();
        if let Some((_, file)) = link.split_once(&start)
            && !file.is_empty()
            && !file.contains('/')
        {
            files.push(get(file)?);
        }
    }

    // Its checksums name every source: those that are not beside the recipe,
    // Alpine keeps. The recipe is a shell script, which is read and not run.
    let folder = gathered.cache.path(&kept);
    let script = fs::read_to_string(folder.join("APKBUILD"))?;
    let mut sources = Vec::new();
    for (sum, name) in checksums(&script) {
        let file = folder.join(name);
        if file.is_file() {
            check(&file, sum)?;
            continue;
        }
        let url = format!("https://distfiles.alpinelinux.org/distfiles/v{release}/{name}");
        let kept = format!("alpine/sources/{name}");
        sources.push(gathered.cache.get_checked(&url, &kept, sum)?);
    }
    Ok(Recipe { files, sources })
}

/// `sha512sums="SUM  NAME…"` of a recipe: each file's checksum and name.
fn checksums(recipe: &str) -> Vec<(&str, &str)> {
    let list = recipe.split("\nsha512sums=\"").nth(1).unwrap_or_default();
    let list = list.split('"').next().unwrap_or_default();
    let lines = list.lines().filter_map(|line| line.trim().split_once("  "));
    lines
        .filter(|(sum, name)| sum.len() == 128 && !name.contains('/'))
        .collect()
}

/// Whether a file of the base image is a package's.
pub fn owned(packages: &[Package]) -> BTreeSet<&Path> {
    let files = packages.iter().flat_map(|package| &package.files);
    files.map(Path::new).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_database() {
        let text = "C:Q1x\nP:libcom_err\nV:1.47.4-r0\nL:GPL-2.0-or-later AND MIT\n\
                    U:https://e2fsprogs.sourceforge.net\no:e2fsprogs\nc:8683\n\
                    F:lib\nR:libcom_err.so.2\nZ:Q1y\nF:etc\nF:usr/lib\nR:x\n\n\
                    P:zlib\nV:1.4-r0\nL:Zlib\no:zlib\nc:b295\n\n";
        let packages = packages(text);
        assert_eq!(packages.len(), 2);
        assert_eq!(packages[0].origin, "e2fsprogs");
        assert_eq!(packages[0].url, "https://e2fsprogs.sourceforge.net");
        assert!(owned(&packages).contains(Path::new("usr/lib/x")));
        assert_eq!(packages[1].license, "Zlib");
    }

    #[test]
    fn a_recipe_is_only_read() {
        let sum = "a".repeat(128);
        let recipe = format!(
            "pkgname=x\nsource=\"https://e.org/x-$pkgver.tar.gz\n\tfix.patch\"\n\
             sha512sums=\"\n{sum}  x-1.0.tar.gz\n{sum}  fix.patch\n{sum}  ../up\n\"\n"
        );
        let names: Vec<_> = checksums(&recipe).iter().map(|(_, name)| *name).collect();
        assert_eq!(names, ["x-1.0.tar.gz", "fix.patch"]);
        assert!(checksums("pkgname=meta\n").is_empty());
    }
}
