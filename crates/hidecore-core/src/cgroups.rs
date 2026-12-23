//! The box's cgroup, from outside: what limits it, freezes it, counts it and ends it. For
//! who runs the box: the daemon on Linux, and the launcher in WSL (ADR 0028, ADR 0033).

use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::costs::held;
use crate::model::VmUsage;

/// What the kernel gives processor time by, in microseconds.
const PERIOD: u64 = 100_000;
/// How long a killed box may take to be gone.
const KILL_TIMEOUT: Duration = Duration::from_secs(10);

/// Hands every controller that the cgroup at `dir` has on to those below it.
pub fn hand_on(dir: &Path) -> io::Result<()> {
    let controllers = fs::read_to_string(dir.join("cgroup.controllers"))?;
    for controller in controllers.split_whitespace() {
        fs::write(dir.join("cgroup.subtree_control"), format!("+{controller}"))?;
    }
    Ok(())
}

/// Keeps what is in the cgroup at `dir` to so many bytes of memory and processors.
pub fn limit(dir: &Path, memory: Option<u64>, cpus: Option<u32>) -> io::Result<()> {
    let set = |file, value: String| {
        fs::write(dir.join(file), value)
            .map_err(|error| io::Error::other(format!("limiting the engine ({file}): {error}")))
    };
    if let Some(memory) = memory {
        set("memory.max", memory.to_string())?;
    }
    if let Some(cpus) = cpus {
        set("cpu.max", format!("{} {PERIOD}", u64::from(cpus) * PERIOD))?;
    }
    Ok(())
}

/// Stops all that is in it without any processor time, or lets it go on.
pub fn freeze(dir: &Path, frozen: bool) -> io::Result<()> {
    fs::write(dir.join("cgroup.freeze"), if frozen { "1" } else { "0" })
}

/// Ends all that is in it at once.
pub fn kill(dir: &Path) -> io::Result<()> {
    fs::write(dir.join("cgroup.kill"), "1")
}

/// Ends what is in the cgroup at `dir`, and removes it with those below.
pub fn clear(dir: &Path) -> io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    kill(dir)?;
    let deadline = Instant::now() + KILL_TIMEOUT;
    loop {
        match remove(dir) {
            // Its processes are still on their way out.
            Err(error)
                if error.kind() == io::ErrorKind::ResourceBusy && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            result => return result,
        }
    }
}

fn remove(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            remove(&entry.path())?;
        }
    }
    match fs::remove_dir(dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// What all in it hold and have used. `None` where the kernel does not count it.
pub fn usage(dir: &Path) -> Option<VmUsage> {
    let read = |file| fs::read_to_string(dir.join(file)).ok();
    let current = read("memory.current")?.trim().parse().ok()?;
    let (memory, cpu) = (read("memory.stat")?, read("cpu.stat")?);
    Some(VmUsage {
        memory: held(current, |name| field(&memory, name)),
        cpu: field(&cpu, "usage_usec")? * 1000,
    })
}

/// A line `name value`.
fn field(text: &str, name: &str) -> Option<u64> {
    let mut lines = text.lines().filter_map(|line| line.split_once(' '));
    lines.find(|(one, _)| *one == name)?.1.trim().parse().ok()
}
