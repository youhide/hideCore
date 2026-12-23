//! hideCore's folder on Windows (ADR 0033), as the installer puts it there: every file of it.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::PathBuf;

use hidecore_core::licenses::{FILE, Licenses};

use crate::{Gathered, crates, go, guest, linux};

#[derive(clap::Args)]
pub struct Args {
    /// The folder, whole. It gets the list.
    folder: PathBuf,
    /// The guest, with the list of its own.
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

/// Our programs in it.
const PROGRAMS: [(&str, &str); 3] = [
    ("bin/hidecore.exe", "hidecore-cli"),
    ("bin/hidecored.exe", "hidecore-daemon"),
    ("bin/hidecore-ui.exe", "hidecore-ui"),
];

/// The base image, whose list has the crates of our agent. That is the launcher, too.
const BASE: &str = "guest/base.tar.gz";
const LAUNCHER: &str = "guest/distribution.tar.gz";
const PASTA: &str = "guest/pasta";

const DOCKER: [&str; 4] = [
    "docker/bin/docker.exe",
    "docker/bin/docker-credential-wincred.exe",
    "docker/buildx/docker-buildx.exe",
    "docker/compose/docker-compose.exe",
];

pub fn gather(gathered: &mut Gathered, args: &Args) -> io::Result<PathBuf> {
    let list = args.folder.join(FILE);
    let mut missing: BTreeSet<_> = PROGRAMS.iter().map(|(path, _)| *path).collect();
    missing.extend([BASE, LAUNCHER, PASTA]);
    missing.extend(DOCKER);
    for file in guest::files(&args.folder)? {
        let name = file.strip_prefix(&args.folder).expect("inside it");
        let name = name.to_string_lossy().replace('\\', "/");
        if !missing.remove(&*name) {
            if file != list {
                gathered.problem(format!("{name}: in the package, and nobody's"));
            }
        } else if name == BASE {
            match Licenses::read(&args.guest.join(FILE))? {
                Some(mut guest) => {
                    // WSL has its own.
                    guest.programs.retain(|one| one.name != guest::KERNEL);
                    gathered.licenses.merge(guest);
                }
                None => gathered.problem(format!("the guest has no {FILE}")),
            }
        } else if DOCKER.contains(&&*name) && go::gather(gathered, &file, false)?.is_none() {
            gathered.problem(format!("{name}: no Go program"));
        }
    }
    for name in missing {
        gathered.problem(format!("{name} is not in {}", args.folder.display()));
    }
    linux::pasta(gathered, &args.alpine, &args.passt)?;
    crates::gather(
        gathered,
        &PROGRAMS.map(|(_, program)| program),
        &[&args.target],
    )?;
    let about = include_str!("sources-windows.txt");
    fs::create_dir_all(&gathered.sources)?;
    fs::write(gathered.sources.join("README.txt"), about)?;
    Ok(list)
}
