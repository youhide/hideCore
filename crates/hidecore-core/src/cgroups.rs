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

/// Whether no process is left in the cgroup at `dir` and those below it.
pub fn is_empty(dir: &Path) -> io::Result<bool> {
    let events = fs::read_to_string(dir.join("cgroup.events"))?;
    Ok(events.lines().any(|line| line == "populated 0"))
}

/// Ends what is in the cgroup at `dir`, if there is one, and waits until it has ended.
pub fn end(dir: &Path) -> io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    kill(dir)?;
    let deadline = Instant::now() + KILL_TIMEOUT;
    // Its processes are on their way out.
    while !is_empty(dir)? {
        if Instant::now() >= deadline {
            return Err(io::Error::other("what ran in the box does not end"));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

/// Ends what is in the cgroup at `dir`, and removes it with those below.
pub fn clear(dir: &Path) -> io::Result<()> {
    end(dir)?;
    remove(dir)
}

/// Removes the cgroup at `dir` with those below it. Folders alone: the kernel's files go
/// with them.
pub(crate) fn remove(dir: &Path) -> io::Result<()> {
    let gone = |error: io::Error| match error.kind() {
        io::ErrorKind::NotFound => Ok(()),
        _ => Err(error),
    };
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => return gone(error),
    };
    for entry in entries {
        let entry = entry?;
        // Of a link this says that it is one.
        if entry.file_type()?.is_dir() {
            remove(&entry.path())?;
        }
    }
    fs::remove_dir(dir).or_else(gone)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cgroup_with_nobody_in_it() {
        let dir = tempfile::tempdir().unwrap();
        assert!(is_empty(dir.path()).is_err());
        for (events, empty) in [
            ("populated 0\nfrozen 0\n", true),
            ("populated 1\nfrozen 0\n", false),
        ] {
            fs::write(dir.path().join("cgroup.events"), events).unwrap();
            assert_eq!(is_empty(dir.path()).unwrap(), empty);
        }
    }
}
