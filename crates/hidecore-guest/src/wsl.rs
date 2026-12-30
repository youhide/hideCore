//! The launcher in hideCore's own WSL distribution (ADR 0033): what the daemon does on
//! Linux before the box is there, and the way from Windows into it.
//!
//! WSL starts it as root of the distribution, which is root of the VM that all of the user's
//! distributions share. **Nothing in the box may be that root.** So root makes what only root
//! can: the mounts of the drives and the box's cgroup. Then it starts the box for
//! [`OWNER`], an ordinary user, and becomes that user itself for as long as it runs. And the
//! box is sealed against vsock ([`crate::seal`]).
//!
//! Two files of it are there. `/hidecore-launch` came with the distribution and stays. It
//! unpacks a base system and otherwise starts the one that came with that, which the box
//! cannot write either: root runs it.

use hidecore_guest::remove::remove_all;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt, chown};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use hidecore_core::boxed::{self as shared_box, DOOR, Spec};
use hidecore_core::cgroups;
use hidecore_core::guest::{AGENT_PORT, STREAM_PORT};
use hidecore_core::kvm;
use hidecore_core::room::UNWRITTEN;
use hidecore_core::subids::{self, Both, Given, Range};
use hidecore_core::wsl::{
    self as shared, Answer, Ask, Folder, HOLD, INSTALL, LAUNCHER, LOOK, OWNER, Place, TRIM,
};
use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, fstat, major, minor, mknodat, openat, statat,
};
use rustix::io::Errno;
use rustix::mount::{UnmountFlags, mount_bind, unmount};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::UnixStream;
use tokio_vsock::{VMADDR_CID_ANY, VMADDR_CID_HOST, VsockAddr, VsockListener};

use crate::boxed::{self, Started};
use crate::{limits, sys};

/// What the program is called, by which it knows that it is the launcher.
pub const NAME: &str = "hidecore-launch";
/// How it unpacks as the owner.
const UNPACK: &str = "unpack";

/// Everything of hideCore's in the distribution.
const ROOM: &str = "/hidecore";
/// Where drives are, and nothing else that is mounted.
const DRIVES: &str = "/mnt";
const CGROUPS: &str = "/sys/fs/cgroup";
const CGROUP: &str = "hidecore";

/// What WSL reads before it starts the distribution, and what this version wants there.
const SETTINGS: &str = "/etc/wsl.conf";
const WANTED: &str = include_str!("../../../guest/wsl/wsl.conf");

/// How long the box may take to have its agent listen.
const BOOT_TIMEOUT: Duration = Duration::from_secs(60);
fn failed(what: impl std::fmt::Display, error: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{what}: {error}"))
}

fn guests() -> PathBuf {
    Path::new(ROOM).join("guest")
}

pub fn run(args: &[String]) -> ExitCode {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        [INSTALL, name] => install(name),
        [UNPACK, folder] => unpack(Path::new(folder)),
        [HOLD, name] => hand_over(name).and_then(|()| hold(name)),
        [shared::ROOM] => room(None),
        [TRIM] => told(),
        [LOOK] => look(),
        _ => Err(io::Error::other(
            "install NAME, hold NAME, room, trim, or look",
        )),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            log!("box: {error}");
            // For whoever reads what `wsl.exe` complains of.
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// A name is one folder's and no way to another.
fn guest(name: &str) -> io::Result<PathBuf> {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
    if name.is_empty() || !name.chars().all(plain) {
        return Err(io::Error::other(format!(
            "no name of a base system: {name}"
        )));
    }
    Ok(guests().join(name))
}

fn folder(path: &Path, owner: u32, mode: u32) -> io::Result<()> {
    fs::create_dir_all(path)?;
    chown(path, Some(owner), Some(owner))?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

fn remove(path: &Path) -> io::Result<()> {
    match remove_all(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(failed(path.display(), error)),
        _ => Ok(()),
    }
}

/// Unpacks what comes on the standard input as the base system `name`, and removes others:
/// each is some 230 MB.
fn install(name: &str) -> io::Result<()> {
    let guest = guest(name)?;
    let partial = guests().join("partial");
    remove(&partial)?;
    folder(&partial, 0, 0o755)?;
    // Not through a buffer: another process reads the rest.
    let mut input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut length = [0; 8];
    input.read_exact(&mut length)?;
    let length = u64::from_be_bytes(length);
    let pasta = partial.join("pasta");
    let copied = io::copy(&mut (&mut input).take(length), &mut File::create(&pasta)?)?;
    if copied != length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    fs::set_permissions(&pasta, fs::Permissions::from_mode(0o755))?;
    // The box's root has to own the system, so its owner unpacks it.
    let base = partial.join("base");
    folder(&base, OWNER, 0o755)?;
    let unpacked = Command::new(std::env::current_exe()?)
        .args([UNPACK, &base.to_string_lossy()])
        .uid(OWNER)
        .gid(OWNER)
        .stdin(Stdio::from(input))
        .status()?;
    if !unpacked.success() {
        return Err(failed("unpacking the base system", unpacked));
    }
    // Root runs this one, so it is where the box does not get, and is not the box's to write.
    let launcher = partial.join(NAME);
    fs::copy(base.join("sbin/hidecore-guest"), &launcher)?;
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755))?;
    for other in fs::read_dir(guests())? {
        let other = other?.path();
        if other != partial {
            remove(&other)?;
        }
    }
    fs::rename(&partial, &guest)
}

fn unpack(folder: &Path) -> io::Result<()> {
    let input = io::BufReader::new(io::stdin().lock());
    let mut packed = tar::Archive::new(flate2::read::GzDecoder::new(input));
    packed.set_preserve_permissions(true);
    packed.unpack(folder)
}

/// Goes on as the launcher that came with the base system `name`.
fn hand_over(name: &str) -> io::Result<()> {
    let launcher = guest(name)?.join(NAME);
    if std::env::current_exe()? != Path::new(LAUNCHER) {
        return Ok(());
    }
    if !launcher.is_file() {
        return Ok(());
    }
    Err(Command::new(launcher).args([HOLD, name]).exec())
}

/// Says what is in the disk, and what else is known of it.
fn room(more: Option<shared::Room>) -> io::Result<()> {
    let disk = File::open(ROOM)?;
    let now = rustix::fs::fstatfs(&disk)?;
    say(&shared::Room {
        used: (now.f_blocks - now.f_bfree) * now.f_bsize as u64,
        errors: errors(&disk),
        ..more.unwrap_or_default()
    })
}

/// Tells Windows what is free. It takes the root of all distributions, so the box and its agent
/// cannot.
fn told() -> io::Result<()> {
    let disk = File::open(ROOM)?;
    // What was deleted a moment ago is free once it is written down.
    rustix::fs::syncfs(&disk)?;
    let trimmed = trim(&disk).map_err(|error| failed("telling Windows what is free", error))?;
    room(Some(shared::Room {
        trimmed: Some(trimmed),
        ..shared::Room::default()
    }))
}

/// How many errors ext4 has written down in the disk since it was made. It counts one when it
/// comes upon it, and not before.
fn errors(disk: &File) -> Option<u64> {
    let device = fstat(disk).ok()?.st_dev;
    let link = format!("/sys/dev/block/{}:{}", major(device), minor(device));
    let name = fs::read_link(link).ok()?;
    let count = Path::new("/sys/fs/ext4").join(name.file_name()?);
    let count = fs::read_to_string(count.join("errors_count")).ok()?;
    count.trim().parse().ok()
}

/// Has ext4 read what it knows of every file, which it checks by its sums as it does.
fn look() -> io::Result<()> {
    let disk = OwnedFd::from(File::open(ROOM)?);
    let mut damaged = 0;
    walk(&disk, fstat(&disk)?.st_dev, &mut damaged);
    room(Some(shared::Room {
        damaged: Some(damaged),
        ..shared::Room::default()
    }))
}

/// Everything in `folder` that is on the same disk. The engine may run, so that something is gone
/// or refused says nothing.
fn walk(folder: &OwnedFd, device: u64, damaged: &mut u64) {
    let mut note = |error: Errno| {
        // As ext4 says that a structure, a sum, or a block is wrong.
        if matches!(error, Errno::UCLEAN | Errno::BADMSG | Errno::IO) {
            *damaged += 1;
        }
    };
    let entries = match Dir::read_from(folder) {
        Ok(entries) => entries,
        Err(error) => return note(error),
    };
    let mut folders = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                note(error);
                break;
            }
        };
        let name = entry.file_name();
        if name == c"." || name == c".." {
            continue;
        }
        match statat(folder, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat)
                if FileType::from_raw_mode(stat.st_mode) == FileType::Directory
                    && stat.st_dev == device =>
            {
                folders.push(name.to_owned());
            }
            Ok(_) => {}
            Err(error) => note(error),
        }
    }
    let how = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    for name in folders {
        match openat(folder, &name, how, Mode::empty()) {
            Ok(inner) => walk(&inner, device, damaged),
            Err(Errno::UCLEAN | Errno::BADMSG | Errno::IO) => *damaged += 1,
            Err(_) => {}
        }
    }
}

/// Tells what is free, piece by piece: on a large disk that is slow it takes minutes, and who
/// waits may want to know how far it is, or to leave it.
fn trim(disk: &File) -> io::Result<u64> {
    /// Eight of the groups that ext4 keeps its maps of free blocks for.
    const PIECE: u64 = 1 << 30;
    let size = rustix::fs::fstatfs(disk)?;
    let total = size.f_blocks * size.f_bsize as u64;
    let (mut done, mut trimmed) = (0, 0);
    while let Some(free) = sys::trim(disk.as_fd(), done, PIECE)? {
        trimmed += free;
        done += PIECE;
        say(&shared::Trimming {
            done: done.min(total),
            total,
        })?;
    }
    Ok(trimmed)
}

fn answer(answer: &Answer) -> io::Result<()> {
    say(answer)
}

fn say(answer: &impl serde::Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(answer).map_err(io::Error::other)?;
    line.push(b'\n');
    let mut out = io::stdout().lock();
    out.write_all(&line)?;
    out.flush()
}

/// Runs the box until it ends or the standard input does.
fn hold(name: &str) -> io::Result<()> {
    let guest = guest(name)?;
    if !guest.is_dir() {
        return answer(&Answer::Missing);
    }
    // One line, and not a byte of the next.
    let mut line = Vec::new();
    let mut input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut byte = [0];
    while input.read(&mut byte)? == 1 && byte != *b"\n" {
        line.push(byte[0]);
    }
    let start = serde_json::from_slice(&line).map_err(io::Error::other)?;
    let (held, child) = match begin(&guest, start) {
        Ok(begun) => begun,
        Err(error) => {
            log!("box: {error}");
            return answer(&Answer::Failed {
                why: error.to_string(),
            });
        }
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(held.serve(child))
}

struct Held {
    vm: String,
    cgroup: PathBuf,
    door: PathBuf,
    /// Whether the box has a `/dev/kvm`.
    kvm: bool,
    /// `None`: root could not open it, and has said why.
    unwritten: Option<Unwritten>,
}

/// All that takes root, and the box. Whoever comes back from here with one is root no more.
fn begin(guest: &Path, start: Ask) -> io::Result<(Held, Started)> {
    let Ask::Start {
        shares,
        memory,
        cpus,
        boot,
    } = start
    else {
        return Err(io::Error::other("it is to be started first"));
    };
    let vm = vm()?;
    let cgroup = make_cgroup(memory, cpus)?;
    leave_drives()?;
    be_mount(guest)?;
    if let Err(error) = settle(Path::new(SETTINGS), WANTED) {
        // It runs as well with those it has.
        log!("box: {error}");
    }
    let room = Path::new(ROOM);
    for share in &shares {
        mount_drive(share, Path::new(&share.there))?;
    }
    let (data, run) = (room.join("data"), room.join("run"));
    remove(&run)?;
    folder(room, 0, 0o755)?;
    let kvm = own_kvm(room).unwrap_or_else(|error| {
        // Everything else works without it.
        log!("box: {error}");
        false
    });
    let door = run.join(DOOR);
    for path in [&data, &run, &door] {
        folder(path, OWNER, 0o700)?;
    }
    let spec = Spec {
        base: guest.join("base"),
        data,
        run,
        cgroup: cgroup.clone(),
        pasta: guest.join("pasta"),
        windows: None,
        memory,
        cpus,
        ports: None,
        boot,
        sealed: true,
    };
    let mut child = boxed::start(&spec, ids(), Some(OWNER))?;
    // Only root may open it, and the box is not to have it: it runs already.
    let unwritten = Unwritten::of(room)
        .inspect_err(|error| log!("box: {error}"))
        .ok();
    sys::become_user(OWNER)?;
    let agent = shared_box::socket(&door, STREAM_PORT.max(AGENT_PORT));
    let deadline = Instant::now() + BOOT_TIMEOUT;
    while !(agent.exists() && shared_box::socket(&door, AGENT_PORT).exists()) {
        if child.child.try_wait()?.is_some() {
            let ended = child.wait()?;
            return Err(failed("the box did not start", ended));
        }
        if Instant::now() >= deadline {
            cgroups::kill(&cgroup)?;
            child.wait()?;
            return Err(io::Error::other("the box did not start in time"));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let held = Held {
        vm,
        cgroup,
        door,
        kvm,
        unwritten,
    };
    Ok((held, child))
}

/// Gives the distribution the settings of this version. It is imported once and stays, so it
/// may have those of an older one. WSL reads them at the distribution's next start.
fn settle(file: &Path, wanted: &str) -> io::Result<()> {
    match fs::read(file) {
        Ok(there) if there == wanted.as_bytes() => return Ok(()),
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            return Err(failed(file.display(), error));
        }
        _ => {}
    }
    // In one step: WSL never finds half of them.
    let partial = file.with_extension("partial");
    let written = fs::write(&partial, wanted)
        .and_then(|()| fs::set_permissions(&partial, fs::Permissions::from_mode(0o644)))
        .and_then(|()| fs::rename(&partial, file));
    written.map_err(|error| failed(file.display(), error))
}

/// How much Linux may keep of what is still to be written to hideCore's disk. The limit is that
/// disk's: the user's other distributions have theirs as they were. It goes with the disk, which has
/// another number at the next start.
///
/// The files are open from when the launcher was root: it is asked for this long after.
struct Unwritten {
    max_bytes: File,
    max_ratio: File,
    strict_limit: File,
}

impl Unwritten {
    /// That of the disk of `folder`.
    fn of(folder: &Path) -> io::Result<Self> {
        let device = fs::metadata(folder)?.dev();
        let (major, minor) = (major(device), minor(device));
        Self::open(&PathBuf::from(format!("/sys/class/bdi/{major}:{minor}")))
    }

    fn open(limits: &Path) -> io::Result<Self> {
        let open = |name: &str| {
            let file = limits.join(name);
            let opened = File::options().write(true).open(&file);
            opened.map_err(|error| failed(file.display(), error))
        };
        Ok(Self {
            max_bytes: open("max_bytes")?,
            max_ratio: open("max_ratio")?,
            strict_limit: open("strict_limit")?,
        })
    }

    /// Has Linux keep no more than [`UNWRITTEN`], or as much as for any other disk.
    fn make_haste(&self, on: bool) -> io::Result<()> {
        let values = if on {
            [(&self.max_bytes, UNWRITTEN), (&self.strict_limit, 1)]
        } else {
            // In percent of what all disks together may have.
            [(&self.strict_limit, 0), (&self.max_ratio, 100)]
        };
        for (file, value) in values {
            // Each time from the start: the kernel takes one number for one write.
            file.write_all_at(value.to_string().as_bytes(), 0)?;
        }
        Ok(())
    }
}

/// The most that Linux keeps to be written later, in bytes.
fn keeps() -> io::Result<u64> {
    let read = |name: &str| -> io::Result<u64> {
        let value = fs::read_to_string(Path::new("/proc/sys/vm").join(name))?;
        value.trim().parse().map_err(io::Error::other)
    };
    let bytes = read("dirty_bytes")?;
    if bytes > 0 {
        return Ok(bytes);
    }
    let memory = rustix::system::sysinfo();
    let memory = memory.totalram as u64 * u64::from(memory.mem_unit);
    Ok(memory / 100 * read("dirty_ratio")?)
}

/// The IDs of the box's others: next to its owner, and as many as machines can have.
fn ids() -> Both {
    let given = Given {
        containers: Range {
            first: OWNER + 1,
            count: subids::CONTAINERS,
        },
        machines: Some(Range {
            first: OWNER + subids::MACHINE,
            count: subids::MACHINES * subids::MACHINE,
        }),
    };
    Both {
        users: given,
        groups: given,
    }
}

/// An empty cgroup for the box, which its owner may do with as it likes, within the limits.
/// The distribution has a namespace of its own for these, so nobody else's are here.
fn make_cgroup(memory: Option<u64>, cpus: Option<u32>) -> io::Result<PathBuf> {
    let whole = Path::new(CGROUPS);
    let ours = whole.join(CGROUP);
    let made = (|| {
        cgroups::clear(&ours)?;
        // One with processes in it hands on only some controllers, or none.
        empty(whole)?;
        cgroups::hand_on(whole)?;
        fs::create_dir(&ours)?;
        cgroups::hand_on(&ours)?;
        let cgroup = ours.join("box");
        fs::create_dir(&cgroup)?;
        cgroups::limit(&cgroup, memory, cpus)?;
        for file in [
            "",
            "cgroup.procs",
            "cgroup.threads",
            "cgroup.subtree_control",
            "cgroup.freeze",
            "cgroup.kill",
        ] {
            chown(cgroup.join(file), Some(OWNER), Some(OWNER))?;
        }
        Ok(cgroup)
    })();
    made.map_err(|error: io::Error| failed("the box's cgroup", error))
}

/// Moves the processes at the top of the distribution's cgroups, WSL's own and this one, to
/// one below.
fn empty(whole: &Path) -> io::Result<()> {
    let processes = fs::read_to_string(whole.join("cgroup.procs"))?;
    if processes.is_empty() {
        return Ok(());
    }
    // Handed on while there were processes, a controller such as `cpuset` lets none move.
    let control = whole.join("cgroup.subtree_control");
    for controller in fs::read_to_string(&control)?.split_whitespace() {
        fs::write(&control, format!("-{controller}"))?;
    }
    let others = whole.join("others");
    fs::create_dir_all(&others)?;
    for pid in processes.lines() {
        match fs::write(others.join("cgroup.procs"), pid) {
            Err(error) if error.raw_os_error() != Some(libc::ESRCH) => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

/// Takes away the drives that a launcher before this one left mounted.
fn leave_drives() -> io::Result<()> {
    let mounts = fs::read_to_string("/proc/self/mounts")?;
    let mut ours: Vec<_> = mounts.lines().filter_map(drive_of).collect();
    // Those in others first.
    ours.reverse();
    for target in ours {
        unmount(target.as_str(), UnmountFlags::DETACH).map_err(|error| failed(&target, error))?;
    }
    Ok(())
}

/// Where a line of `/proc/self/mounts` has a drive that the launcher mounted.
fn drive_of(line: &str) -> Option<String> {
    let mut words = line.split(' ');
    let (_, target, kind) = (words.next()?, words.next()?, words.next()?);
    let target = target
        .replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\134", "\\");
    let is_drive = matches!(kind, "9p" | "virtiofs" | "drvfs");
    // What WSL mounts for itself is elsewhere, or right below its own folder.
    let is_ours =
        target.starts_with(ROOM) || target.starts_with(DRIVES) && !target.starts_with("/mnt/wsl");
    (is_drive && is_ours).then_some(target)
}

/// Puts this program where WSL looks for `mount`. Not the one that the distribution came
/// with, which may be older than that.
fn be_mount(guest: &Path) -> io::Result<()> {
    let (link, new) = (Path::new("/bin/mount"), Path::new("/bin/.mount"));
    match fs::remove_file(new) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    std::os::unix::fs::symlink(guest.join(NAME), new)?;
    fs::rename(new, link).map_err(|error| failed("/bin/mount", error))
}

/// Mounts a folder of Windows'. Its files are the owner's, so they are root's in the box.
///
/// How much Linux keeps of them is left as WSL has it, `cache=mmap`. With more, also what a
/// file is like, a file that changes on Windows keeps its old size here, and is cut off or
/// cannot be read. With less there is no writable shared `mmap`, which databases need.
fn mount_drive(folder: &Folder, target: &Path) -> io::Result<()> {
    fs::create_dir_all(target)?;
    let options = format!("uid={OWNER},gid={OWNER}");
    // WSL's own program for it, which goes by the name it is called.
    let helper = ["/sbin/mount.drvfs", "/usr/sbin/mount.drvfs"]
        .into_iter()
        .find(|path| Path::new(path).exists())
        .unwrap_or("/init");
    let output = Command::new(helper)
        .arg0("mount.drvfs")
        .arg(&folder.here)
        .arg(target)
        .args(["-o", &options])
        .stdin(Stdio::null())
        .output()
        .map_err(|error| failed(helper, error))?;
    if output.status.success() {
        return Ok(());
    }
    let said = [output.stderr, output.stdout].concat();
    let said = String::from_utf8_lossy(&said);
    Err(failed(
        format_args!("the folder {}", folder.here),
        said.trim(),
    ))
}

/// Gives the box a `/dev/kvm`, if the VM's kernel has one, and returns whether it does. It is open
/// to every user: Linux machines have others than the box, and nobody else reaches it (ADR 0041).
///
/// All of the user's distributions have one `/dev` between them: another owner of the device in
/// it would be another in each. So this makes a device of its own, and puts it over that one in
/// this distribution's mounts, which are its own.
fn own_kvm(room: &Path) -> io::Result<bool> {
    let device = Path::new(kvm::DEVICE);
    let there = match fs::metadata(device) {
        Ok(there) => there,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(failed(device.display(), error)),
    };
    if there.uid() == OWNER {
        // From a launcher before this one, which may have kept it to the owner.
        fs::set_permissions(device, fs::Permissions::from_mode(0o666))
            .map_err(|error| failed(device.display(), error))?;
        return Ok(true);
    }
    let made = (|| {
        // On the distribution's disk: WSL lets nobody open a device in `/run`.
        let own = room.join("kvm");
        match fs::remove_file(&own) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mode = Mode::from_raw_mode(0o600);
        mknodat(CWD, &own, FileType::CharacterDevice, mode, there.rdev())?;
        chown(&own, Some(OWNER), Some(OWNER))?;
        // Whatever the umask is.
        fs::set_permissions(&own, fs::Permissions::from_mode(0o666))?;
        mount_bind(&own, device)?;
        Ok(true)
    })();
    made.map_err(|error: io::Error| failed(device.display(), error))
}

/// What Windows calls the VM.
fn vm() -> io::Result<String> {
    let helper = ["/bin/wslinfo", "/usr/bin/wslinfo"]
        .into_iter()
        .find(|path| Path::new(path).exists())
        .unwrap_or("/init");
    let output = Command::new(helper)
        .arg0("wslinfo")
        .arg("--vm-id")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| failed("asking for the VM's ID", error))?;
    let said = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if output.status.success() && !said.is_empty() {
        return Ok(said);
    }
    Err(failed("asking for the VM's ID", output.status))
}

impl Held {
    async fn serve(self, mut child: Started) -> io::Result<()> {
        // Not before: the box is not to have any of them.
        let ready = self.listen().map(|ports| Answer::Ready {
            place: Place::Vsock {
                vm: self.vm.clone(),
                ports,
            },
            kvm: self.kvm,
            keeps: keeps().unwrap_or_else(|error| {
                // Then it always makes haste.
                log!("box: {error}");
                u64::MAX
            }),
        });
        match ready {
            Ok(ready) => answer(&ready)?,
            Err(error) => {
                log!("box: {error}");
                cgroups::kill(&self.cgroup)?;
                return answer(&Answer::Failed {
                    why: error.to_string(),
                });
            }
        }
        let ended = tokio::task::spawn_blocking(move || child.wait());
        tokio::pin!(ended);
        let mut asked = BufReader::new(tokio::io::stdin()).lines();
        loop {
            tokio::select! {
                ended = &mut ended => {
                    log!("the box ended, {}", ended.map_err(io::Error::other)??);
                    // The runtime would wait for whoever still reads the input.
                    std::process::exit(0);
                }
                line = asked.next_line() => match line {
                    Ok(Some(line)) => answer(&self.answer(&line))?,
                    _ => break,
                },
            }
        }
        cgroups::kill(&self.cgroup)?;
        ended.await.map_err(io::Error::other)??;
        Ok(())
    }

    fn answer(&self, line: &str) -> Answer {
        let done = |result: io::Result<()>| match result {
            Ok(()) => Answer::Done,
            Err(error) => Answer::Failed {
                why: error.to_string(),
            },
        };
        match serde_json::from_str(line) {
            Ok(Ask::Pause) => done(cgroups::freeze(&self.cgroup, true)),
            Ok(Ask::Resume) => done(cgroups::freeze(&self.cgroup, false)),
            Ok(Ask::Usage) => Answer::Usage {
                usage: cgroups::usage(&self.cgroup),
            },
            Ok(Ask::Haste { on }) => done(match &self.unwritten {
                Some(unwritten) => unwritten.make_haste(on),
                None => Err(io::Error::other("the disk's limits could not be opened")),
            }),
            Ok(Ask::Start { .. }) => done(Err(io::Error::other("it runs already"))),
            Err(error) => done(Err(io::Error::other(error))),
        }
    }

    /// Listens for Windows on free ports, and passes on what comes to the agent's sockets.
    fn listen(&self) -> io::Result<Vec<(u32, u32)>> {
        /// As in the VM (`door.rs`).
        const QUEUE: i32 = 4096;
        // Two files for each connection, as the agent has. What runs in the box begins with
        // the usual number again.
        limits::of_the_agent();
        let mut ports = Vec::new();
        for port in [AGENT_PORT, STREAM_PORT] {
            let any = VsockAddr::new(VMADDR_CID_ANY, libc::VMADDR_PORT_ANY);
            let listener = VsockListener::bind(any).map_err(|error| failed("vsock", error))?;
            rustix::net::listen(&listener, QUEUE)?;
            ports.push((port, listener.local_addr()?.port()));
            tokio::spawn(carry(listener, shared_box::socket(&self.door, port)));
        }
        Ok(ports)
    }
}

async fn carry(listener: VsockListener, socket: PathBuf) {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                log!("vsock: {error}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        // Any distribution of this user's could ask.
        if peer.cid() != VMADDR_CID_HOST {
            log!("connection from {peer:?}: refused");
            continue;
        }
        let socket = socket.clone();
        tokio::spawn(async move {
            match UnixStream::connect(&socket).await {
                Ok(agent) => hidecore_stream::join(stream, agent).await,
                Err(error) => log!("{}: {error}", socket.display()),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_mounts_of_drives_are_taken_away() {
        let ours = |line| drive_of(line);
        let drive = r"C:\134 /mnt/c/Users/Ana\040Maria 9p rw,aname=drvfs 0 0";
        assert_eq!(ours(drive).as_deref(), Some("/mnt/c/Users/Ana Maria"));
        for others in [
            "drivers /usr/lib/wsl/drivers 9p ro 0 0",
            "none /mnt/wsl tmpfs rw 0 0",
            "none /mnt/wslg/doc 9p rw 0 0",
            "/dev/sdd / ext4 rw 0 0",
        ] {
            assert_eq!(ours(others), None, "{others}");
        }
    }

    #[test]
    fn a_disk_has_its_limit_and_loses_it_again() {
        let limits = tempfile::tempdir().unwrap();
        let there = |name: &str| fs::read_to_string(limits.path().join(name)).unwrap();
        assert!(Unwritten::open(limits.path()).is_err());
        for name in ["max_bytes", "max_ratio", "strict_limit"] {
            fs::write(limits.path().join(name), "").unwrap();
        }
        let unwritten = Unwritten::open(limits.path()).unwrap();
        // More than once: it comes and goes with the room on the drive.
        for _ in 0..2 {
            unwritten.make_haste(true).unwrap();
            assert_eq!(there("max_bytes"), UNWRITTEN.to_string());
            assert_eq!(there("strict_limit"), "1");
            unwritten.make_haste(false).unwrap();
            assert_eq!(there("max_ratio"), "100");
            assert_eq!(there("strict_limit"), "0");
        }
    }

    #[test]
    fn an_older_distribution_gets_the_settings_of_this_version() {
        let folder = std::env::temp_dir().join(format!("hidecore-settings-{}", std::process::id()));
        fs::create_dir_all(&folder).expect("a folder");
        let file = folder.join("wsl.conf");
        for before in [None, Some("[interop]\nenabled = false\n"), Some(WANTED)] {
            if let Some(before) = before {
                fs::write(&file, before).expect("written");
            }
            settle(&file, WANTED).expect("settled");
            assert_eq!(fs::read_to_string(&file).expect("read"), WANTED);
            assert_eq!(fs::read_dir(&folder).expect("listed").count(), 1);
        }
        fs::remove_dir_all(&folder).expect("removed");
    }

    #[test]
    fn it_wants_no_display_server() {
        assert!(WANTED.contains("[general]\nguiApplications = false\n"));
    }

    #[test]
    fn a_name_is_no_way_out() {
        assert!(guest("base-1-2").is_ok());
        for bad in ["", "..", "a/b", "/etc", "partial/../x"] {
            assert!(guest(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn nobody_in_the_box_has_an_id_of_root_s() {
        let ids = ids().users;
        let machines = ids.machines.expect("some");
        assert!(ids.containers.first > OWNER);
        assert_eq!(ids.containers.first + ids.containers.count, machines.first);
        // The last that Linux has is 2^32 - 2, and some programs stop at 2^31.
        assert!(machines.first + machines.count < 1 << 31);
    }
}
