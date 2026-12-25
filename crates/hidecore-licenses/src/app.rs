//! The app: every file of the bundle.

use std::fs;
use std::io;
use std::path::PathBuf;

use hidecore_core::licenses::{FILE, Licenses};

use crate::{Gathered, crates, go};

#[derive(clap::Args)]
pub struct Args {
    /// hideCore.app, whole but for its signature. It gets the list.
    app: PathBuf,
    /// The guests: a folder for each processor, with the list of its own.
    #[arg(long)]
    guest: PathBuf,
}

/// Our programs in it.
const PROGRAMS: [(&str, &str); 5] = [
    ("MacOS/hidecore", "hidecore-cli"),
    ("MacOS/hidecored", "hidecore-daemon"),
    ("MacOS/hidecore-ui", "hidecore-ui"),
    (
        "Helpers/hideCore Computer.app/Contents/MacOS/hidecore-computer",
        "hidecore-computer",
    ),
    (
        "Helpers/Linux Programs.app/Contents/MacOS/hidecore-screen",
        "hidecore-screen",
    ),
];

const TARGETS: [&str; 2] = ["aarch64-apple-darwin", "x86_64-apple-darwin"];

/// What we drew and wrote.
const OURS: [&str; 7] = [
    "Helpers/hideCore Computer.app/Contents/Info.plist",
    "Helpers/hideCore Computer.app/Contents/Resources/hidecore.icns",
    "Helpers/Linux Programs.app/Contents/Info.plist",
    "Helpers/Linux Programs.app/Contents/Resources/hidecore.icns",
    "Info.plist",
    "Library/LaunchAgents/io.github.youhide.hidecore.daemon.plist",
    "Resources/hidecore.icns",
];

pub fn gather(gathered: &mut Gathered, args: &Args) -> io::Result<PathBuf> {
    let contents = args.app.join("Contents");
    let list = contents.join("Resources").join(FILE);
    let mut folders = vec![contents.clone()];
    let mut ours = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder)? {
            let file = entry?.path();
            if file.is_dir() {
                folders.push(file);
                continue;
            }
            let name = file.strip_prefix(&contents).expect("inside it");
            let name = name.to_string_lossy().into_owned();
            let guest = name.strip_prefix("Resources/guest/");
            if let Some((_, program)) = PROGRAMS.iter().find(|(path, _)| *path == name) {
                ours.push(*program);
            } else if let Some((arch, "base.img" | "kernel")) =
                guest.and_then(|name| name.split_once('/'))
            {
                match Licenses::read(&args.guest.join(arch).join(FILE))? {
                    Some(guest) => gathered.licenses.merge(guest),
                    None => gathered.problem(format!("the guest for {arch} has no {FILE}")),
                }
            } else if OURS.contains(&&*name) || file == list {
            } else if name.starts_with("Resources/docker/") {
                if go::gather(gathered, &file, false)?.is_none() {
                    gathered.problem(format!("{name}: no Go program"));
                }
            } else {
                gathered.problem(format!("{name}: in the app, and nobody's"));
            }
        }
    }
    if ours.len() != PROGRAMS.len() {
        gathered.problem(format!(
            "not all of our programs are in {}",
            contents.display()
        ));
    }
    crates::gather(gathered, &ours, &TARGETS)?;
    let about = include_str!("sources.txt");
    fs::create_dir_all(&gathered.sources)?;
    fs::write(gathered.sources.join("README.txt"), about)?;
    Ok(list)
}
