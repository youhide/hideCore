//! Where machines are. In the VM they have a disk of their own beside the data disk (ADR 0037, 2):
//! XFS, on which a second file can have the blocks of the first, so that a snapshot takes a moment.
//! It is there from the first machine made with it. Those from before stay on the data disk until
//! something wants to clone them. In the box on Linux there is no such disk, and all are on the
//! data disk, whatever that is.

use std::fs::{self, File};
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Instant;

use hidecore_guest::snapshots;
use hidecore_guest::sys::grow_xfs;
use rustix::mount::{MountFlags, UnmountFlags};

use crate::init::{DATA, is_blank, mount_fs, size_of};
use crate::reaper::reaper;

/// Where it is mounted.
pub const DISK: &str = "/mnt/machines";

/// The folder of all machines, on either disk.
const MACHINES: &str = "machines";

/// There while the disk is formatted for the first time, on the data disk. It says that what is on
/// the other one was never a machine.
const FORMATTING: &str = ".formatting-machines";

/// Everything it has is said here, and not left to the version of the tool: that of Alpine 3.25
/// turns `metadir` on by itself, which Linux 6.18 calls experimental.
const FEATURES: [&str; 8] = [
    "-m",
    "crc=1,finobt=1,inobtcount=1,rmapbt=1,reflink=1,bigtime=1,metadir=0",
    "-i",
    "sparse=1,nrext64=1,exchange=0",
    "-n",
    "parent=0",
    // A page that changes after a snapshot takes a block of its own, and not 128 KiB: databases are
    // faster so while there is a snapshot (ADR 0037). It cannot be given to a disk later.
    "-d",
    "cowextsize=1",
];

/// What is deleted takes no room on the Mac either.
const OPTIONS: &str = "discard";

#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    /// There is no such disk, and machines are on the data disk.
    None,
    /// The device was never formatted: nobody has made a machine yet.
    New(String),
    Mounted,
    /// Why it cannot be used. What is on it is left alone.
    Broken(String),
}

static STATE: Mutex<State> = Mutex::new(State::None);

fn state() -> State {
    STATE.lock().expect("never poisoned").clone()
}

/// Mounts the disk if there are machines on it. The data disk is mounted by now.
pub fn attach(device: &str) {
    let found = if !Path::new(device).exists() {
        State::Broken(format!("there is no {device}"))
    } else if formatting().exists() {
        match mounted(device) {
            // It was finished, and the note about it came back with a crash.
            State::Mounted if own().exists() => match formatted() {
                Ok(()) => State::Mounted,
                Err(error) => State::Broken(error.to_string()),
            },
            State::Mounted => match rustix::mount::unmount(DISK, UnmountFlags::empty()) {
                Ok(()) => State::New(device.to_owned()),
                Err(error) => State::Broken(error.to_string()),
            },
            _ => State::New(device.to_owned()),
        }
    } else {
        match is_blank(device) {
            Ok(true) => State::New(device.to_owned()),
            Ok(false) => mounted(device),
            Err(error) => State::Broken(error.to_string()),
        }
    };
    if let State::Broken(why) = &found {
        log!("the machines' disk: {why}");
    }
    *STATE.lock().expect("never poisoned") = found;
}

/// Mounts a disk that is formatted, whose journal the kernel sees to. No repair is tried where that
/// fails, since it may cost files.
fn mounted(device: &str) -> State {
    let begin = Instant::now();
    let mount = || {
        fs::create_dir_all(DISK)?;
        mount_fs(device, DISK, "xfs", MountFlags::NOATIME, OPTIONS)
    };
    if let Err(error) = mount() {
        return State::Broken(error.to_string());
    }
    log!(
        "machines' disk mounted in {} ms",
        begin.elapsed().as_millis()
    );
    // What is there works without the rest of the disk.
    match fill(device) {
        Ok(false) => {}
        Ok(true) => log!("the machines' disk is larger now"),
        Err(error) => log!("the machines' disk stays at the size it had: {error}"),
    }
    State::Mounted
}

/// Grows it to the size of its device. Returns whether it grew.
fn fill(device: &str) -> io::Result<bool> {
    let disk = File::open(DISK)?;
    let now = rustix::fs::fstatvfs(&disk)?;
    let blocks = size_of(device)? / now.f_frsize;
    grow_xfs(disk.as_fd(), blocks)?;
    Ok(rustix::fs::fstatvfs(&disk)?.f_blocks > now.f_blocks)
}

/// Has the disk ready for a new machine, or for one that moves there. The first one waits until
/// it is formatted.
pub fn ready() -> io::Result<()> {
    let mut state = STATE.lock().expect("never poisoned");
    if let State::New(device) = &*state {
        *state = format(device)?;
    }
    match &*state {
        State::Broken(why) => Err(io::Error::other(broken(why))),
        _ => Ok(()),
    }
}

/// What the user is told of a disk that cannot be used.
fn broken(why: &str) -> String {
    format!(
        "the disk that Linux machines are on cannot be opened, and nothing on it was changed: {why}"
    )
}

fn formatting() -> PathBuf {
    Path::new(DATA).join(FORMATTING)
}

/// From here on the disk is never formatted again: this is on the data disk before any machine is
/// on the other.
fn formatted() -> io::Result<()> {
    fs::remove_file(formatting())?;
    File::open(DATA)?.sync_all()
}

fn format(device: &str) -> io::Result<State> {
    let begin = Instant::now();
    File::create(formatting())?.sync_all()?;
    File::open(DATA)?.sync_all()?;
    // The disk is an empty sparse file (`-K`), or was never finished (`-f`).
    let mut tool = Command::new("/sbin/mkfs.xfs");
    tool.args(["-q", "-f", "-K", "-L", "machines"])
        .args(FEATURES)
        .arg(device);
    let (exit, _, stderr) = reaper().output(&mut tool)?;
    if exit.code != Some(0) {
        let said = stderr.trim();
        return Err(io::Error::other(format!("mkfs.xfs: {exit}: {said}")));
    }
    let state = mounted(device);
    if state == State::Mounted {
        fs::create_dir(own())?;
        fs::set_permissions(own(), fs::Permissions::from_mode(0o700))?;
        rustix::fs::syncfs(File::open(DISK)?)?;
        formatted()?;
        log!(
            "machines' disk formatted in {} ms",
            begin.elapsed().as_millis()
        );
    }
    Ok(state)
}

/// Why machines are missing, if they are.
pub fn trouble() -> Option<String> {
    match state() {
        State::Broken(why) => Some(broken(&why)),
        _ => None,
    }
}

/// Where it is mounted, if it is.
pub fn is_mounted() -> bool {
    state() == State::Mounted
}

/// The folder of the machines on the data disk.
pub fn old() -> PathBuf {
    Path::new(DATA).join(MACHINES)
}

/// The folder of the machines on their own disk.
fn own() -> PathBuf {
    Path::new(DISK).join(MACHINES)
}

/// The folders that have machines: first the one that counts where both have the same.
pub fn all() -> Vec<PathBuf> {
    let own = is_mounted().then(own);
    own.into_iter().chain([old()]).collect()
}

/// What is in those folders, in that order.
pub fn entries() -> io::Result<Vec<fs::DirEntry>> {
    let mut entries = Vec::new();
    for folder in all() {
        for entry in fs::read_dir(folder)? {
            entries.push(entry?);
        }
    }
    Ok(entries)
}

/// Sees to the machines that were moving here when the VM ended ([`snapshots::moved`]).
pub fn recover() -> io::Result<Vec<PathBuf>> {
    let new = own();
    match state() {
        State::None => Ok(Vec::new()),
        State::Broken(_) => snapshots::moved(&old(), None),
        // Nothing can be on one that was never formatted.
        State::New(_) | State::Mounted => snapshots::moved(&old(), Some(&new)),
    }
}

/// The folder that a new machine is made in, once the disk is [`ready`].
pub fn for_new() -> PathBuf {
    if is_mounted() { own() } else { old() }
}

/// Whether a folder is on the disk that new machines are on, now and later: not on the data disk
/// while the machines' own one waits to be formatted.
pub fn is_for_new(folder: &Path) -> bool {
    match state() {
        State::None => folder.starts_with(old()),
        State::Mounted => folder.starts_with(own()),
        State::New(_) | State::Broken(_) => false,
    }
}

/// The folder that a machine is in, beside the others of its disk.
pub fn beside(name: &str) -> PathBuf {
    let own = own();
    if own.join(name).exists() { own } else { old() }
}

/// A machine's own folder.
pub fn place(name: &str) -> PathBuf {
    beside(name).join(name)
}

/// Whether a machine is on the data disk although machines have one of their own.
pub fn is_to_move(name: &str) -> bool {
    state() != State::None && beside(name) == old()
}

/// What may be taken of the disk that new machines are on.
pub fn room() -> io::Result<u64> {
    match state() {
        State::New(device) => {
            let size = size_of(&device)?;
            Ok(hidecore_core::machine::room(size, size))
        }
        State::Broken(why) => Err(io::Error::other(broken(&why))),
        _ => snapshots::room(&for_new()),
    }
}
