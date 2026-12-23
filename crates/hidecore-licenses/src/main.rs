//! Lists what a hideCore package carries from others: each program and
//! library with its version, its license and its texts, and the sources of
//! those whose license asks for them. Nothing in a package may be left over: a
//! file that nobody answers for, or a license that is not known, is an error.
//!
//! ```text
//! hidecore-licenses guest ROOT --kernel guest/kernel --alpine 3.25 …
//! hidecore-licenses app hideCore.app --guest DIR …
//! hidecore-licenses linux FOLDER --guest DIR/x86_64 …
//! hidecore-licenses windows FOLDER --guest DIR …
//! ```
//!
//! The first runs while the guest's base image is built, where its files still
//! are files, and the others when the app is packaged. Both read what the
//! programs say of themselves: Cargo's lock file, the module list inside every
//! Go program, Alpine's database. What none of them says is in `known.toml`.

mod alpine;
mod app;
mod cache;
mod crates;
mod go;
mod guest;
mod known;
mod linux;
mod texts;
mod windows;

use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use hidecore_core::licenses::{Licenses, Program};

use crate::cache::Cache;
use crate::known::Known;
use crate::texts::Texts;

#[derive(Parser)]
#[command(about = "Lists what a hideCore package carries from others")]
struct Args {
    /// Where downloads are kept between runs.
    #[arg(long, global = true, default_value = "target/licenses")]
    cache: PathBuf,
    /// The folder that gets the sources our licenses ask us to hand on.
    #[arg(long, global = true, default_value = "target/sources")]
    sources: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// The guest's kernel and base image.
    Guest(guest::Args),
    /// The app, with what the guest's own list says.
    App(app::Args),
    /// hideCore's folder on Linux, with the same.
    Linux(linux::Args),
    /// hideCore's folder on Windows, with the same.
    Windows(windows::Args),
}

/// What a run gathers.
struct Gathered {
    known: Known,
    texts: Texts,
    cache: Cache,
    sources: PathBuf,
    licenses: Licenses,
    /// Everything that is wrong, to be said at once.
    problems: Vec<String>,
}

impl Gathered {
    fn problem(&mut self, problem: impl Into<String>) {
        let problem = problem.into();
        if !self.problems.contains(&problem) {
            self.problems.push(problem);
        }
    }

    /// Lists a program. One without a license we know, or without a text, is a
    /// problem.
    fn add(&mut self, mut program: Program, texts: Vec<String>) {
        let name = format!("{} {}", program.name, program.version);
        match texts::parse(&program.license) {
            Ok(license) => {
                program.sources = texts::asks_for_sources(&license);
                let texts = if texts.is_empty() {
                    texts::canonical(&license)
                } else {
                    texts
                };
                if texts.is_empty() {
                    self.problem(format!("{name}: no license text"));
                }
                self.licenses.add(program, texts);
            }
            Err(error) => self.problem(format!("{name}: {error}")),
        }
    }

    /// Puts a file among the sources.
    fn source(&self, file: &std::path::Path, folder: &str, name: &str) -> io::Result<()> {
        let folder = self.sources.join(folder);
        std::fs::create_dir_all(&folder)?;
        std::fs::copy(file, folder.join(name)).map(drop)
    }
}

fn run(args: Args) -> io::Result<()> {
    let mut gathered = Gathered {
        known: Known::read()?,
        texts: Texts::load()?,
        cache: Cache::new(args.cache)?,
        sources: args.sources,
        licenses: Licenses::default(),
        problems: Vec::new(),
    };
    let out = match args.command {
        Command::Guest(args) => guest::gather(&mut gathered, &args)?,
        Command::App(args) => app::gather(&mut gathered, &args)?,
        Command::Linux(args) => linux::gather(&mut gathered, &args)?,
        Command::Windows(args) => windows::gather(&mut gathered, &args)?,
    };
    if !gathered.problems.is_empty() {
        return Err(io::Error::other(format!(
            "{} problems:\n  {}",
            gathered.problems.len(),
            gathered.problems.join("\n  ")
        )));
    }
    gathered.licenses.sort();
    let text = serde_json::to_vec(&gathered.licenses).map_err(io::Error::other)?;
    std::fs::write(&out, &text)?;
    let programs = &gathered.licenses.programs;
    println!(
        "{}: {} programs, {} of them with their sources, {} texts, {} KB",
        out.display(),
        programs.len(),
        programs.iter().filter(|program| program.sources).count(),
        gathered.licenses.texts.len(),
        text.len() / 1000
    );
    Ok(())
}

fn main() -> ExitCode {
    match run(Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("licenses: {error}");
            ExitCode::FAILURE
        }
    }
}
