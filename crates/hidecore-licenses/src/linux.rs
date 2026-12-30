//! hideCore's folder on Linux (ADR 0029): every file of it. All its packages
//! have the same one.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::PathBuf;

use hidecore_core::licenses::{FILE, Licenses, Part, Program};

use crate::cache::texts_in;
use crate::{Gathered, alpine, crates, go, guest, texts};

#[derive(clap::Args)]
pub struct Args {
    /// The folder, whole. It gets the list.
    folder: PathBuf,
    /// The guest for its processor, with the list of its own.
    #[arg(long)]
    guest: PathBuf,
    /// The target our programs were built for.
    #[arg(long)]
    target: String,
    /// Alpine's release, as in `guest/versions`.
    #[arg(long)]
    alpine: String,
    /// The release of passt there.
    #[arg(long)]
    passt: String,
}

/// Our programs in it, and the one that comes before it in an AppImage.
const PROGRAMS: [(&str, &str); 4] = [
    ("bin/hidecore", "hidecore-cli"),
    ("bin/hidecored", "hidecore-daemon"),
    ("bin/hidecore-ui", "hidecore-ui"),
    ("bin/hidecore-computer", "hidecore-computer"),
];
const IN_FRONT: &str = "hidecore-appimage";

pub fn gather(gathered: &mut Gathered, args: &Args) -> io::Result<PathBuf> {
    let list = args.folder.join(FILE);
    let mut missing: BTreeSet<_> = PROGRAMS.iter().map(|(path, _)| *path).collect();
    missing.extend(["guest/base.tar.gz", "guest/hidecore-guest", "guest/pasta"]);
    for file in guest::files(&args.folder)? {
        let name = file.strip_prefix(&args.folder).expect("inside it");
        let name = name.to_string_lossy().into_owned();
        missing.remove(&*name);
        let program = name.rsplit('/').next().unwrap_or(&name);
        if PROGRAMS.iter().any(|(path, _)| *path == name) || file == list {
        } else if name == "guest/base.tar.gz" {
            match Licenses::read(&args.guest.join(FILE))? {
                Some(mut guest) => {
                    // The computer has its own.
                    guest.programs.retain(|one| one.name != guest::KERNEL);
                    gathered.licenses.merge(guest);
                }
                None => gathered.problem(format!("the guest has no {FILE}")),
            }
        } else if name == "guest/hidecore-guest" {
            // The base image's, with its crates in that list.
        } else if name.starts_with("guest/")
            && gathered.known.pasta.files.iter().any(|one| one == program)
        {
            // Below, once for all its files.
        } else if name.starts_with("docker/") {
            docker(gathered, &file, &name, program, &args.alpine)?;
        } else {
            gathered.problem(format!("{name}: in the package, and nobody's"));
        }
    }
    for name in missing {
        gathered.problem(format!("{name} is not in {}", args.folder.display()));
    }
    pasta(gathered, &args.alpine, &args.passt)?;
    let ours = PROGRAMS.iter().map(|(_, program)| *program);
    let ours: Vec<_> = ours.chain([IN_FRONT]).collect();
    crates::gather(gathered, &ours, &[&args.target])?;
    fonts(gathered);
    let about = include_str!("sources-linux.txt");
    fs::create_dir_all(&gathered.sources)?;
    fs::write(gathered.sources.join("README.txt"), about)?;
    Ok(list)
}

/// Those inside the app, for a computer without any: `scripts/subset-fonts.sh`.
fn fonts(gathered: &mut Gathered) {
    let program = Program {
        part: Part::HideCore,
        name: "DejaVu Sans and DejaVu Sans Mono".to_owned(),
        version: "2.37".to_owned(),
        license: "Bitstream-Vera".to_owned(),
        from: "https://dejavu-fonts.github.io".to_owned(),
        sources: false,
        texts: Vec::new(),
    };
    let text = include_str!("../../../assets/fonts/LICENSE-DejaVu.txt");
    gathered.add(program, vec![text.to_owned()]);
}

/// One of Docker's programs, with the libraries in it if it is static.
fn docker(
    gathered: &mut Gathered,
    file: &std::path::Path,
    name: &str,
    program: &str,
    release: &str,
) -> io::Result<()> {
    let linked = gathered.known.linked.clone();
    let libraries: Vec<_> = linked
        .iter()
        .filter(|one| one.files.iter().any(|file| file == program))
        .collect();
    let replaceable = libraries.iter().any(|one| one.license.contains("LGPL"));
    match go::gather(gathered, file, replaceable)? {
        None => gathered.problem(format!("{name}: no Go program")),
        Some(true) if libraries.is_empty() => gathered.problem(format!(
            "{name}: static, with C code, and known.toml says nothing of its libraries"
        )),
        Some(_) => {}
    }
    for library in libraries {
        guest::library(gathered, library, &Vec::new(), release)?;
    }
    Ok(())
}

/// The program that we build, with what is linked into it.
pub fn pasta(gathered: &mut Gathered, release: &str, passt: &str) -> io::Result<()> {
    let known = gathered.known.pasta.clone();
    if known.version != passt {
        gathered.problem(format!(
            "known.toml is for passt {} and this is {}",
            known.version, passt
        ));
    }
    let name = known.source.url.rsplit('/').next().unwrap_or("passt");
    let source = gathered.cache.get_checked(
        &known.source.url,
        &format!("pasta/{name}"),
        &known.source.sha256,
    )?;
    gathered.source(&source, "pasta", name)?;
    let texts = texts_in(&source)?;
    let program = Program {
        part: Part::Vm,
        name: "pasta (passt)".to_owned(),
        version: known.version,
        license: known.license,
        from: known.from,
        sources: false,
        texts: Vec::new(),
    };
    gathered.add(program, texts);
    let index = alpine::index(gathered, release)?;
    for name in &known.alpine {
        let package = index.iter().find(|(_, one)| one.name == *name);
        let Some((_, package)) = package else {
            gathered.problem(format!("Alpine {release} has no {name}"));
            continue;
        };
        // A few functions of hundreds of megabytes: the license as SPDX has it.
        let license = texts::parse(&package.license).map_err(io::Error::other)?;
        if texts::asks_for_sources(&license) {
            gathered.problem(format!("{name}: its license asks for its sources"));
        }
        let program = Program {
            part: Part::Vm,
            name: name.clone(),
            version: package.version.clone(),
            license: package.license.clone(),
            from: package.url.clone(),
            sources: false,
            texts: Vec::new(),
        };
        gathered.add(program, texts::canonical(&license));
    }
    Ok(())
}
