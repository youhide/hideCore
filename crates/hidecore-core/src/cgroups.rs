//! The box's cgroup, from outside: what limits it, freezes it, counts it and ends it. For
//! who runs the box: the daemon on Linux, and the launcher in WSL (ADR 0028, ADR 0033).

#[cfg(target_os = "linux")]
use std::ffi::CString;
use std::fs;
use std::io;
#[cfg(target_os = "linux")]
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, open, openat, unlinkat};
#[cfg(target_os = "linux")]
use rustix::io::Errno;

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

/// Takes back what [`hand_on`] gave. Until then nothing can run in the cgroup at `dir`
/// itself, which is where whoever gave it starts the next one.
pub fn take_back(dir: &Path) -> io::Result<()> {
    let handed = fs::read_to_string(dir.join("cgroup.subtree_control"))?;
    for controller in handed.split_whitespace() {
        fs::write(dir.join("cgroup.subtree_control"), format!("-{controller}"))?;
    }
    Ok(())
}

/// What the engine does with a controller: without it, that does not work.
const USES: [(&str, &str); 5] = [
    ("memory", "limits on memory, and telling how much is used"),
    ("cpu", "limits on processor time"),
    ("pids", "limits on the number of processes"),
    ("cpuset", "containers for some of the processors only"),
    ("io", "limits on what disks read and write"),
];

/// Those that no cgroup of a user has on most systems, and few containers ask for.
const RARE: [&str; 2] = ["cpuset", "io"];

/// The controllers that the cgroup at `dir` does not have.
pub fn lacking(dir: &Path) -> io::Result<Vec<String>> {
    let has = fs::read_to_string(dir.join("cgroup.controllers"))?;
    let lacks = USES.into_iter().map(|(name, _)| name);
    let lacks = lacks.filter(|name| has.split_whitespace().all(|one| one != *name));
    Ok(lacks.map(str::to_owned).collect())
}

/// What does not work without these controllers, for the log.
pub fn without(lacking: &[String]) -> Option<String> {
    say(lacking.iter().map(String::as_str).collect())
}

/// The same for the user, who hears nothing of those that nearly nobody has.
pub fn missed(lacking: &[String]) -> Option<String> {
    let mut lacking: Vec<_> = lacking.iter().map(String::as_str).collect();
    lacking.retain(|name| !RARE.contains(name));
    say(lacking)
}

fn say(lacking: Vec<&str>) -> Option<String> {
    let uses = USES.into_iter().filter(|(name, _)| lacking.contains(name));
    let uses: Vec<_> = uses.map(|(_, use_)| use_).collect();
    if uses.is_empty() {
        return None;
    }
    let them = match &lacking[..] {
        [first @ .., last] if !first.is_empty() => format!("{} and {last}", first.join(", ")),
        _ => lacking.concat(),
    };
    Some(format!(
        "Your services get no cgroup controller for {them} on this computer. What does not work \
         without: {}.",
        uses.join("; ")
    ))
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

/// All that is in the cgroup at a folder stands still for as long as this is there.
pub struct Frozen(PathBuf);

impl Frozen {
    pub fn new(dir: &Path) -> io::Result<Self> {
        const TIMEOUT: Duration = Duration::from_secs(5);
        let frozen = Self(dir.to_owned());
        freeze(dir, true)?;
        let deadline = Instant::now() + TIMEOUT;
        // A program may be in the middle of something in the kernel.
        while !says(dir, "frozen 1")? {
            if Instant::now() >= deadline {
                return Err(io::Error::other("something in it does not stand still"));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(frozen)
    }
}

impl Drop for Frozen {
    fn drop(&mut self) {
        // Gone, or it can be written.
        let _ = freeze(&self.0, false);
    }
}

/// Ends all that is in it at once.
pub fn kill(dir: &Path) -> io::Result<()> {
    fs::write(dir.join("cgroup.kill"), "1")
}

/// Whether no process is left in the cgroup at `dir` and those below it.
pub fn is_empty(dir: &Path) -> io::Result<bool> {
    says(dir, "populated 0")
}

fn says(dir: &Path, wanted: &str) -> io::Result<bool> {
    let events = fs::read_to_string(dir.join("cgroup.events"))?;
    Ok(events.lines().any(|line| line == wanted))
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
#[cfg(target_os = "linux")]
pub fn clear(dir: &Path) -> io::Result<()> {
    end(dir)?;
    remove(dir)
}

/// Removes the cgroup at `dir` and those below it, deepest first, or says that there is still
/// a process in one. Without recursion, and with one open at a time: whoever has a cgroup may
/// nest others in it without end.
#[cfg(target_os = "linux")]
pub fn remove(dir: &Path) -> io::Result<()> {
    let failed = |error: Errno| {
        let error = io::Error::from(error);
        io::Error::new(error.kind(), format!("removing {}: {error}", dir.display()))
    };
    let mut here = match open(dir, FOLDER, Mode::empty()) {
        Err(Errno::NOENT) => return Ok(()),
        here => here.map_err(failed)?,
    };
    let mut names: Vec<CString> = Vec::new();
    loop {
        if let Some(name) = one_below(&here).map_err(failed)? {
            match openat(&here, &name, FOLDER, Mode::empty()) {
                // Somebody else was faster.
                Err(Errno::NOENT) => {}
                below => {
                    here = below.map_err(failed)?;
                    names.push(name);
                }
            }
            continue;
        }
        let Some(name) = names.pop() else { break };
        here = openat(&here, c"..", FOLDER, Mode::empty()).map_err(failed)?;
        match unlinkat(&here, &name, AtFlags::REMOVEDIR) {
            Ok(()) | Err(Errno::NOENT) => {}
            Err(error) => return Err(failed(error)),
        }
    }
    match unlinkat(CWD, dir, AtFlags::REMOVEDIR) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(error) => Err(failed(error)),
    }
}

#[cfg(target_os = "linux")]
const FOLDER: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// The name of a folder in `folder`, if there is one.
#[cfg(target_os = "linux")]
fn one_below(folder: &OwnedFd) -> Result<Option<CString>, Errno> {
    for entry in Dir::read_from(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        if entry.file_type() == FileType::Directory && name != c"." && name != c".." {
            return Ok(Some(name.to_owned()));
        }
    }
    Ok(None)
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

    #[cfg(target_os = "linux")]
    #[test]
    fn cgroups_nested_very_deeply_go() {
        let place = tempfile::tempdir().unwrap();
        let top = place.path().join("one");
        fs::create_dir(&top).unwrap();
        let mut folder = open(&top, FOLDER, Mode::empty()).unwrap();
        for _ in 0..5_000 {
            rustix::fs::mkdirat(&folder, "d", Mode::RWXU).unwrap();
            rustix::fs::mkdirat(&folder, "e", Mode::RWXU).unwrap();
            folder = openat(&folder, "d", FOLDER, Mode::empty()).unwrap();
        }
        // Its path would be longer than any may be, and files stand for a process in one.
        let flags = OFlags::CREATE | OFlags::WRONLY;
        rustix::fs::openat(&folder, "process", flags, Mode::RWXU).unwrap();
        let small = std::thread::Builder::new().stack_size(256 << 10);
        small
            .spawn(move || {
                assert!(remove(&top).is_err());
                unlinkat(&folder, "process", AtFlags::empty()).unwrap();
                remove(&top).unwrap();
                assert!(!top.exists());
                remove(&top).unwrap();
            })
            .unwrap()
            .join()
            .unwrap();
    }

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

    #[test]
    fn what_a_computer_does_not_give() {
        let dir = tempfile::tempdir().unwrap();
        let lacks = |has: &str| {
            fs::write(dir.path().join("cgroup.controllers"), has).unwrap();
            lacking(dir.path()).unwrap()
        };
        assert!(lacks("cpuset cpu io memory hugetlb pids\n").is_empty());
        // As with systemd: worth a word in the log, and none to the user.
        let usual = lacks("cpu memory pids\n");
        assert_eq!(usual, ["cpuset", "io"]);
        assert_eq!(missed(&usual), None);
        assert!(without(&usual).unwrap().contains(" for cpuset and io on "));
        let some = missed(&lacks("memory pids\n")).unwrap();
        assert!(some.contains(" for cpu on ") && some.contains("processor time"));
        assert!(!some.contains("disks"), "{some}");
        assert_eq!(lacks("\n").len(), USES.len());
        assert_eq!(without(&[]), None);
        assert!(lacking(&dir.path().join("none")).is_err());
    }
}
