//! `hidecore migrate`: what the copy from another engine says in a terminal.

use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use hidecore_client::migrate::{self, Event, Plan, Report, Side};
use hidecore_client::show::Size;

pub fn run(
    source: &Side,
    target: &Side,
    control: &Path,
    dry_run: bool,
    anonymous_volumes: bool,
) -> io::Result<()> {
    let plan = migrate::plan(source, target, anonymous_volumes)?;
    for (volume, containers) in plan.in_use() {
        eprintln!(
            "Warning: {} is using the volume {volume}. Its copy may catch a write halfway: stop \
             it first for a clean one.",
            containers.join(", ")
        );
    }
    let report = if dry_run {
        would(&plan)
    } else {
        copy(source, target, control, &plan)
    };
    let (from, to) = (&source.name, &target.name);
    println!(
        "\n{} {} ({}) and {} ({}) from {from} to {to}.",
        if dry_run { "Would copy" } else { "Copied" },
        migrate::count(report.images, "image"),
        Size(report.image_bytes),
        migrate::count(report.volumes, "volume"),
        Size(report.volume_bytes),
    );
    if dry_run && report.images > 1 {
        println!("Images share layers, so they take less than that together.");
    }
    for left in report.left(to) {
        println!("{left}");
    }
    if report.anonymous_volumes > 0 {
        println!("  (--anonymous-volumes copies those too)");
    }
    println!(
        "Containers, networks and the build cache are not migrated: create the containers again \
         in {to}, with `docker compose up` or `docker run`. {from} still has everything."
    );
    match report.failed.len() {
        0 => Ok(()),
        failed => Err(io::Error::other(format!(
            "{failed} could not be copied; running this again copies only what is missing"
        ))),
    }
}

/// Lists what a copy would do.
fn would(plan: &Plan) -> Report {
    let mut report = plan.report.clone();
    for item in plan.items() {
        let size = item.size.unwrap_or(0);
        match item.kind {
            migrate::Kind::Image => {
                report.images += 1;
                report.image_bytes += size;
            }
            migrate::Kind::Volume => {
                report.volumes += 1;
                report.volume_bytes += size;
            }
        }
        match item.size {
            Some(size) => println!("  {item}  {}", Size(size)),
            None => println!("  {item}"),
        }
    }
    report
}

fn copy(source: &Side, target: &Side, control: &Path, plan: &Plan) -> Report {
    // A line that writes over itself, only for a person: a log gets the
    // finished lines alone.
    let person = io::stderr().is_terminal();
    let clear = || {
        if person {
            eprint!("\r\x1b[K");
        }
    };
    let mut now = None;
    migrate::copy(
        source,
        target,
        control,
        plan,
        &AtomicBool::new(false),
        &mut |event| match event {
            Event::Begins(item) => now = Some(item),
            Event::Prepares(engine) => {
                clear();
                eprintln!("  {engine} gets the image that copies volumes, about 30 MB");
            }
            Event::At(done) => {
                let Some(item) = now.as_ref().filter(|_| person) else {
                    return;
                };
                // Holes are in a size but are not copied: it may end early.
                let total = item
                    .size
                    .filter(|total| *total >= done)
                    .map(|total| format!(" of {}", Size(total)))
                    .unwrap_or_default();
                eprint!("\r\x1b[K  {item}  {}{total}", Size(done));
                let _ = io::stderr().flush();
            }
            Event::Copied(item, bytes) => {
                clear();
                println!("  {item}  {}", Size(bytes));
            }
            Event::Failed(item, error) => {
                clear();
                eprintln!("  {item}  FAILED: {error}");
            }
        },
    )
}
