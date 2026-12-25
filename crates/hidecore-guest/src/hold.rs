//! Keeps the folders open that containers mount from Windows, so that programs hear of
//! changes below the folder they were given (ADR 0033, 5).
//!
//! Over 9p, as WSL has the drives, Linux forgets a folder that nobody holds and makes another
//! of it for whoever looks next. An event raised on the one is then not heard by who watches
//! the other. Held from before a program begins to watch, it stays one and the same. That is
//! all it is for: what is in the files is right without it.
//!
//! The runtime's wrapper asks for the folders of a container before runc makes it, and new
//! folders are held before anybody hears of them. A folder that a container makes itself is
//! watched before it could be held, so what happens in it is not heard.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use rustix::fs::{Dir, FileType, Mode, OFlags, ResolveFlags, fstat, open, openat, openat2};
use serde_json::Value;

use crate::init::HOST;

/// In [`crate::init::HOLD`], which the environments have, too.
const SOCKET: &str = "/run/held/socket";

/// The most folders that are held.
const MOST: usize = 10_000;
/// Below these nobody watches, and there are many.
const LEFT_OUT: [&str; 2] = ["node_modules", ".git"];
/// How long a container's start waits for its folders at most.
const PATIENCE: Duration = Duration::from_secs(5);
/// How long folders are held for a container that has yet to run.
const TO_START: Duration = Duration::from_secs(60);
/// How many folders are read at once: each is a question to Windows.
const AT_ONCE: usize = 8;

static HOLDER: OnceLock<Holder> = OnceLock::new();

/// Reading thousands of folders takes seconds, and closing them nearly one, in which other
/// containers start and other projects change. So nothing is locked meanwhile: what is let go of
/// is only put into `gone`, and closed when that is dropped.
struct Holder {
    held: Mutex<Held>,
    /// One of [`Held::reading`] is done.
    read: Condvar,
}

struct Held {
    host: PathBuf,
    root: OwnedFd,
    most: usize,
    mounts: Vec<Mount>,
    /// By their paths on the host, with no links in them.
    folders: BTreeMap<PathBuf, OwnedFd>,
    /// Folders that a container mounts, while what is below them is being read.
    reading: Vec<PathBuf>,
    /// Said once, until there is room again.
    is_full: bool,
}

/// A folder that a container mounts.
struct Mount {
    path: PathBuf,
    /// Its device and inode: containers may name it in several ways.
    is: (u64, u64),
    /// For a container that has yet to run.
    asked: Option<Instant>,
    /// Whether one that runs has it.
    runs: bool,
}

/// A folder with those below it, the nearest to the top first: they are the likelier to be
/// watched, if there is no room for all.
struct Found {
    folders: Vec<(PathBuf, OwnedFd)>,
    /// One there was no room for.
    without: Option<PathBuf>,
}

/// Holds folders from here on, if the host's are on 9p.
pub fn start() -> io::Result<()> {
    if !fs::read_to_string("/proc/self/mountinfo")?
        .lines()
        .any(is_plan9)
    {
        return Ok(());
    }
    let listener = UnixListener::bind(SOCKET)?;
    let holder = HOLDER.get_or_init(|| Holder::new(HOST, MOST).expect("is mounted"));
    std::thread::spawn(move || {
        for asked in listener.incoming().flatten() {
            // Each by itself: every container asks, also those with nothing of the host's.
            std::thread::spawn(move || {
                if let Err(error) = answer(asked, holder) {
                    log!("holding folders: {error}");
                }
            });
        }
    });
    Ok(())
}

/// Whether a line of `mountinfo` has a folder of the host's over 9p. `statfs` does not tell:
/// it says what the other end has.
fn is_plan9(line: &str) -> bool {
    let Some((mount, of)) = line.split_once(" - ") else {
        return false;
    };
    let target = mount.split(' ').nth(4);
    of.starts_with("9p ") && target.is_some_and(|target| target.starts_with(HOST))
}

fn answer(mut asked: UnixStream, holder: &Holder) -> io::Result<()> {
    asked.set_read_timeout(Some(PATIENCE))?;
    let mut sources = Vec::new();
    asked.read_to_end(&mut sources)?;
    let sources: Vec<String> = serde_json::from_slice(&sources)?;
    for source in sources {
        match holder.hold(&source) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                log!("holding {source}: {error}");
            }
            _ => {}
        }
    }
    // It may have gone on without.
    let _ = asked.write_all(b".");
    Ok(())
}

/// From the runtime's wrapper: returns once the folders that the container of this bundle
/// mounts are held. A container starts without, too.
pub fn ask(bundle: &Path) {
    if !Path::new(SOCKET).exists() {
        return;
    }
    let asked = (|| {
        let spec: Value = serde_json::from_slice(&fs::read(bundle.join("config.json"))?)?;
        let sources = sources(&spec);
        if sources.is_empty() {
            return Ok(());
        }
        let mut holder = UnixStream::connect(SOCKET)?;
        holder.set_read_timeout(Some(PATIENCE))?;
        holder.write_all(&serde_json::to_vec(&sources)?)?;
        holder.shutdown(std::net::Shutdown::Write)?;
        holder.read_exact(&mut [0])
    })();
    if let Err(error) = asked {
        // Nobody reads this while the container starts, but Docker's log has it.
        eprintln!("holding folders: {error}");
    }
}

/// What a container's configuration binds.
fn sources(spec: &Value) -> Vec<&str> {
    let mounts = spec["mounts"].as_array();
    mounts
        .into_iter()
        .flatten()
        .filter(|mount| {
            let options = mount["options"].as_array();
            mount["type"] == "bind"
                || options.is_some_and(|all| all.iter().any(|one| one == "bind" || one == "rbind"))
        })
        .filter_map(|mount| mount["source"].as_str())
        .collect()
}

/// New folders among `paths`, which changed on the host, are held, and those that are gone
/// let go. Before anybody hears of the changes.
pub fn follow(paths: &[String]) {
    if let Some(holder) = HOLDER.get() {
        holder.follow(paths);
    }
}

/// Lets go of what none of the containers that run mounts any more.
pub fn keep<'a>(sources: impl Iterator<Item = &'a str>) {
    if let Some(holder) = HOLDER.get() {
        let mut gone = Vec::new();
        holder.held().keep(sources, &mut gone);
    }
}

impl Holder {
    fn new(host: impl Into<PathBuf>, most: usize) -> io::Result<Self> {
        Ok(Self {
            held: Mutex::new(Held::new(host, most)?),
            read: Condvar::new(),
        })
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().expect("never poisoned")
    }

    /// Holds a folder that a container mounts, with all below it.
    fn hold(&self, source: &str) -> io::Result<()> {
        let mut held = self.held();
        let Some((path, folder)) = held.mount(source)? else {
            return Ok(());
        };
        // Another container of the same project may have asked just before.
        let is_read = |held: &mut Held| held.reading.iter().any(|one| path.starts_with(one));
        held = self
            .read
            .wait_timeout_while(held, PATIENCE, is_read)
            .expect("never poisoned")
            .0;
        if held.folders.contains_key(&path) || is_read(&mut held) {
            return Ok(());
        }
        held.reading.push(path.clone());
        let room = held.room();
        drop(held);
        let found = find_all(path.clone(), folder, room);
        let mut gone = Vec::new();
        let mut held = self.held();
        held.reading.retain(|one| *one != path);
        held.put(found, &mut gone);
        drop(held);
        self.read.notify_all();
        Ok(())
    }

    fn follow(&self, paths: &[String]) {
        for path in paths.iter().map(Path::new) {
            // Before the lock, to be dropped after it.
            let mut gone = Vec::new();
            let mut held = self.held();
            if held.mounts.is_empty() {
                return;
            }
            let Some((path, folder)) = held.look(path, &mut gone) else {
                continue;
            };
            let room = held.room();
            drop(held);
            let found = find_all(path, folder, room);
            self.held().put(found, &mut gone);
        }
    }
}

impl Held {
    fn new(host: impl Into<PathBuf>, most: usize) -> io::Result<Self> {
        let host = host.into();
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
        Ok(Self {
            root: open(&host, flags, Mode::empty())?,
            host,
            most,
            mounts: Vec::new(),
            folders: BTreeMap::new(),
            reading: Vec::new(),
            is_full: false,
        })
    }

    /// How many more folders can be held.
    fn room(&self) -> usize {
        self.most.saturating_sub(self.folders.len())
    }

    /// What is at `path` on the host, and where that really is. Of a link at its end, the
    /// link.
    fn find(&self, path: &Path, more: OFlags) -> io::Result<(OwnedFd, PathBuf)> {
        let flags = OFlags::PATH | OFlags::CLOEXEC | more;
        let resolve = ResolveFlags::IN_ROOT | ResolveFlags::NO_MAGICLINKS;
        let file = openat2(&self.root, path, flags, Mode::empty(), resolve)?;
        let place = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
        let place = place.strip_prefix(&self.host).map_err(io::Error::other)?;
        Ok((file, Path::new("/").join(place)))
    }

    /// Notes a folder that a container mounts, and says where it is. Of a file, nothing.
    fn mount(&mut self, source: &str) -> io::Result<Option<(PathBuf, OwnedFd)>> {
        let (folder, path) = self.find(source.as_ref(), OFlags::empty())?;
        let stat = fstat(&folder)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
            return Ok(None);
        }
        let is = (stat.st_dev, stat.st_ino);
        self.mounts.retain(|mount| mount.path != path);
        self.mounts.push(Mount {
            path: path.clone(),
            is,
            asked: Some(Instant::now()),
            runs: false,
        });
        Ok(Some((path, folder)))
    }

    /// Holds what was found, if it is still wanted. What [`Self::look`] put there meanwhile is
    /// newer.
    fn put(&mut self, found: Found, gone: &mut Vec<OwnedFd>) {
        let mut without = found.without;
        let mut folders = found.folders.into_iter();
        for (path, folder) in folders.by_ref() {
            if !self.is_wanted(&path) || self.folders.contains_key(&path) {
                gone.push(folder);
                continue;
            }
            if self.room() == 0 {
                gone.push(folder);
                without = Some(path);
                break;
            }
            self.folders.insert(path, folder);
        }
        gone.extend(folders.map(|(_, folder)| folder));
        if let Some(path) = without {
            if !self.is_full {
                log!(
                    "more than {} folders are mounted: changes in others, such as {}, \
                     are not heard",
                    self.most,
                    path.display()
                );
            }
            self.is_full = true;
        }
    }

    fn let_go(&mut self, path: &Path, gone: &mut Vec<OwnedFd>) {
        let all: Vec<_> = self
            .folders
            .range(path.to_owned()..)
            .map(|(held, _)| held)
            .take_while(|held| held.starts_with(path))
            .cloned()
            .collect();
        for path in all {
            gone.extend(self.folders.remove(&path));
            self.is_full = false;
        }
    }

    /// Looks at a path that changed, and lets go of what is gone. Returns a folder that is to
    /// be held.
    fn look(&mut self, path: &Path, gone: &mut Vec<OwnedFd>) -> Option<(PathBuf, OwnedFd)> {
        match self.find(path, OFlags::NOFOLLOW) {
            Ok((file, place)) => self.see(file, place, gone),
            Err(_) => {
                let (parent, name) = (path.parent()?, path.file_name()?);
                let (_, parent) = self.find(parent, OFlags::empty()).ok()?;
                self.let_go(&parent.join(name), gone);
                None
            }
        }
    }

    /// Something that changed, which may be a folder that was not there.
    fn see(
        &mut self,
        file: OwnedFd,
        path: PathBuf,
        gone: &mut Vec<OwnedFd>,
    ) -> Option<(PathBuf, OwnedFd)> {
        let identity = |file: &OwnedFd| fstat(file).map(|stat| (stat.st_dev, stat.st_ino));
        let is_folder = fstat(&file)
            .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Directory);
        let before = self.folders.get(&path).map(identity);
        if before.is_some() && is_folder && before == Some(identity(&file)) {
            return None;
        }
        if before.is_some() {
            self.let_go(&path, gone);
        }
        (is_folder && self.is_wanted(&path)).then_some((path, file))
    }

    /// Whether a container mounts it, and not in a folder that is left out.
    fn is_wanted(&self, path: &Path) -> bool {
        self.mounts.iter().any(|mount| {
            path.strip_prefix(&mount.path)
                .is_ok_and(|rest| !rest.iter().any(is_left_out))
        })
    }

    fn keep<'a>(&mut self, sources: impl Iterator<Item = &'a str>, gone: &mut Vec<OwnedFd>) {
        if self.mounts.is_empty() {
            return;
        }
        let run: Vec<_> = sources
            .filter_map(|source| self.find(source.as_ref(), OFlags::empty()).ok())
            .filter_map(|(file, _)| fstat(file).ok())
            .map(|stat| (stat.st_dev, stat.st_ino))
            .collect();
        self.mounts.retain_mut(|mount| {
            let ran = std::mem::replace(&mut mount.runs, run.contains(&mount.is));
            if mount.runs || ran {
                mount.asked = None;
            }
            mount.runs || mount.asked.is_some_and(|asked| asked.elapsed() < TO_START)
        });
        let folders = std::mem::take(&mut self.folders);
        let (wanted, others): (BTreeMap<_, _>, BTreeMap<_, _>) = folders
            .into_iter()
            .partition(|(path, _)| self.is_wanted(path));
        gone.extend(others.into_values());
        self.is_full &= wanted.len() >= self.most;
        self.folders = wanted;
    }
}

fn is_left_out(name: &OsStr) -> bool {
    LEFT_OUT.iter().any(|out| name.as_bytes() == out.as_bytes())
}

/// A folder with those below it, `room` of them at most.
fn find_all(path: PathBuf, folder: OwnedFd, room: usize) -> Found {
    let mut found = Found {
        folders: Vec::new(),
        without: None,
    };
    let Some(room) = room.checked_sub(1) else {
        found.without = Some(path);
        return found;
    };
    let room = AtomicUsize::new(room);
    let mut level = vec![(path, folder)];
    while !level.is_empty() && found.without.is_none() {
        let each = level.len().div_ceil(AT_ONCE);
        let parts: Vec<_> = std::thread::scope(|scope| {
            let parts: Vec<_> = level
                .chunks(each)
                .map(|part| scope.spawn(|| below(part, &room)))
                .collect();
            let parts = parts.into_iter().filter_map(|part| part.join().ok());
            parts.collect()
        });
        found.folders.append(&mut level);
        for mut part in parts {
            level.append(&mut part.folders);
            found.without = found.without.or(part.without);
        }
    }
    found.folders.append(&mut level);
    found
}

/// The folders in these, but for links to some, and as long as there is room.
fn below(folders: &[(PathBuf, OwnedFd)], room: &AtomicUsize) -> Found {
    let to_read = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let to_hold = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut found = Found {
        folders: Vec::new(),
        without: None,
    };
    for (path, folder) in folders {
        let entries = openat(folder, ".", to_read, Mode::empty()).and_then(Dir::new);
        for entry in entries.into_iter().flatten().map_while(Result::ok) {
            let name = OsStr::from_bytes(entry.file_name().to_bytes());
            let may_be = matches!(entry.file_type(), FileType::Directory | FileType::Unknown);
            if !may_be || name == "." || name == ".." || is_left_out(name) {
                continue;
            }
            // One that is gone since, or may not be opened, is nobody's to watch.
            let Ok(folder) = openat(folder, name, to_hold, Mode::empty()) else {
                continue;
            };
            let less = |room: usize| room.checked_sub(1);
            if (room.try_update(Ordering::Relaxed, Ordering::Relaxed, less)).is_err() {
                found.without = Some(path.join(name));
                return found;
            }
            found.folders.push((path.join(name), folder));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(host: &Path, most: usize) -> Holder {
        Holder::new(host.canonicalize().expect("is there"), most).expect("opens")
    }

    fn names(holder: &Holder) -> Vec<String> {
        let held = holder.held();
        let names = held.folders.keys().filter_map(|path| path.to_str());
        names.map(str::to_owned).collect()
    }

    fn make(host: &Path, folders: &[&str]) {
        for folder in folders {
            fs::create_dir_all(host.join(folder)).expect("makes");
        }
    }

    #[test]
    fn a_mounted_folder_is_held_with_what_is_below() {
        let host = tempfile::tempdir().expect("temporary folder");
        let host = host.path();
        make(
            host,
            &[
                "c/app/src/deep",
                "c/app/.git/x",
                "c/app/node_modules/y",
                "c/other",
            ],
        );
        fs::write(host.join("c/app/file"), "").expect("writes");
        std::os::unix::fs::symlink("app", host.join("c/link")).expect("links");
        std::os::unix::fs::symlink("../../other", host.join("c/app/src/out")).expect("links");
        let held = held(host, 100);
        // Named through a link, and a file.
        held.hold("/c/link").expect("holds");
        held.hold("/c/app/file").expect("is no folder");
        assert!(held.hold("/c/gone").is_err());
        assert_eq!(names(&held), ["/c/app", "/c/app/src", "/c/app/src/deep"]);

        // A new folder with something in it already, one that went, and one left out.
        make(host, &["c/app/new/below", "c/app/node_modules/z"]);
        fs::remove_dir(host.join("c/app/src/deep")).expect("removes");
        held.follow(&[
            "/c/link/new".into(),
            "/c/app/src/deep".into(),
            "/c/app/node_modules/z".into(),
            "/c/other".into(),
            "/c/app/file".into(),
        ]);
        let now = ["/c/app", "/c/app/new", "/c/app/new/below", "/c/app/src"];
        assert_eq!(names(&held), now);

        // Another one of the same name.
        fs::rename(host.join("c/app/new"), host.join("c/app/old")).expect("renames");
        make(host, &["c/app/new/other"]);
        held.follow(&["/c/app/new".into(), "/c/app/old".into()]);
        assert_eq!(
            names(&held),
            [
                "/c/app",
                "/c/app/new",
                "/c/app/new/other",
                "/c/app/old",
                "/c/app/old/below",
                "/c/app/src"
            ]
        );
    }

    #[test]
    fn folders_are_let_go_after_the_last_container() {
        let host = tempfile::tempdir().expect("temporary folder");
        make(host.path(), &["app/src", "app-2"]);
        let held = held(host.path(), 100);
        held.hold("/app").expect("holds");
        // It has yet to run, while others do.
        held.held().keep(["/app-2"].into_iter(), &mut Vec::new());
        assert_eq!(names(&held), ["/app", "/app/src"]);
        held.held()
            .keep(["/app", "/app-2"].into_iter(), &mut Vec::new());
        held.hold("/app-2").expect("holds");
        held.held().keep(["/app-2"].into_iter(), &mut Vec::new());
        assert_eq!(names(&held), ["/app-2"]);
        // Not closed yet, as long as others would wait for that.
        let mut gone = Vec::new();
        held.held().keep(std::iter::empty(), &mut gone);
        assert_eq!(gone.len(), 1);
        let held = held.held();
        assert!(held.folders.is_empty() && held.mounts.is_empty());
    }

    #[test]
    fn no_more_than_the_most() {
        let host = tempfile::tempdir().expect("temporary folder");
        make(host.path(), &["app/a/deep", "app/b/deep", "app/c"]);
        let held = held(host.path(), 4);
        held.hold("/app").expect("holds");
        // Those nearest to the top.
        assert_eq!(names(&held), ["/app", "/app/a", "/app/b", "/app/c"]);
        assert!(held.held().is_full);
        // No more are read than there is room for.
        let (top, path) = held
            .held()
            .find("/app".as_ref(), OFlags::empty())
            .expect("is there");
        let found = find_all(path.clone(), top.try_clone().expect("clones"), 3);
        assert_eq!(found.folders.len(), 3);
        assert_eq!(found.without.expect("one is left").parent(), Some(&*path));
        let found = find_all(path.clone(), top, 0);
        assert_eq!((found.folders.len(), found.without), (0, Some(path)));
    }

    #[test]
    fn nobody_waits_for_the_folders_of_another() {
        let host = tempfile::tempdir().expect("temporary folder");
        make(host.path(), &["big/src", "small"]);
        let held = held(host.path(), 100);
        // As while a container starts whose folder takes long to read.
        held.held().mount("/big").expect("is there");
        held.held().reading.push("/big".into());
        held.hold("/small").expect("holds");
        make(host.path(), &["small/new"]);
        held.follow(&["/small/new".into()]);
        held.held().keep(["/small"].into_iter(), &mut Vec::new());
        assert_eq!(names(&held), ["/small", "/small/new"]);

        // But a second one with the same folder does.
        std::thread::scope(|scope| {
            let second = scope.spawn(|| held.hold("/big/src"));
            std::thread::sleep(Duration::from_millis(100));
            assert!(!second.is_finished());
            let (top, path) = held
                .held()
                .find("/big".as_ref(), OFlags::empty())
                .expect("is there");
            let found = find_all(path, top, 100);
            let mut now = held.held();
            now.reading.clear();
            now.put(found, &mut Vec::new());
            drop(now);
            held.read.notify_all();
            second.join().expect("ends").expect("holds");
        });
        assert_eq!(names(&held), ["/big", "/big/src", "/small", "/small/new"]);
    }

    #[test]
    fn only_over_9p() {
        let drive = r"311 274 0:55 / /mnt/host/mnt/c/Users/Ana\040Maria rw - 9p C:\134 rw";
        assert!(is_plan9(drive));
        assert!(!is_plan9(
            "311 274 0:55 / /mnt/host/home/ana rw shared:1 - ext4 /dev/sda rw"
        ));
        assert!(!is_plan9(
            "311 274 0:55 / /usr/lib/wsl/drivers ro - 9p drivers ro"
        ));
    }

    #[test]
    fn what_a_container_mounts() {
        let spec = serde_json::json!({"mounts": [
            {"type": "proc", "source": "proc"},
            {"type": "bind", "source": "/mnt/c/app", "options": ["rbind"]},
            {"source": "/mnt/c/x", "options": ["ro", "bind"]},
        ]});
        assert_eq!(sources(&spec), ["/mnt/c/app", "/mnt/c/x"]);
        assert!(sources(&serde_json::json!({})).is_empty());
    }
}
