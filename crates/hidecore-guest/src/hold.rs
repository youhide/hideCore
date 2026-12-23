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
use std::sync::{Mutex, OnceLock};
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

static HELD: OnceLock<Mutex<Held>> = OnceLock::new();

struct Held {
    host: PathBuf,
    root: OwnedFd,
    most: usize,
    mounts: Vec<Mount>,
    /// By their paths on the host, with no links in them.
    folders: BTreeMap<PathBuf, OwnedFd>,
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

/// Holds folders from here on, if the host's are on 9p.
pub fn start() -> io::Result<()> {
    if !fs::read_to_string("/proc/self/mountinfo")?
        .lines()
        .any(is_plan9)
    {
        return Ok(());
    }
    let listener = UnixListener::bind(SOCKET)?;
    let held = HELD.get_or_init(|| Mutex::new(Held::new(HOST, MOST).expect("is mounted")));
    std::thread::spawn(move || {
        for asked in listener.incoming().flatten() {
            if let Err(error) = answer(asked, held) {
                log!("holding folders: {error}");
            }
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

fn answer(mut asked: UnixStream, held: &Mutex<Held>) -> io::Result<()> {
    asked.set_read_timeout(Some(PATIENCE))?;
    let mut sources = Vec::new();
    asked.read_to_end(&mut sources)?;
    let sources: Vec<String> = serde_json::from_slice(&sources)?;
    let mut held = held.lock().expect("never poisoned");
    for source in sources {
        match held.hold(&source) {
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
    if let Some(held) = HELD.get() {
        held.lock().expect("never poisoned").follow(paths);
    }
}

/// Lets go of what none of the containers that run mounts any more.
pub fn keep<'a>(sources: impl Iterator<Item = &'a str>) {
    if let Some(held) = HELD.get() {
        held.lock().expect("never poisoned").keep(sources);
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
            is_full: false,
        })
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

    /// Holds a folder that a container mounts, with all below it.
    fn hold(&mut self, source: &str) -> io::Result<()> {
        let (folder, path) = self.find(source.as_ref(), OFlags::empty())?;
        let stat = fstat(&folder)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
            return Ok(());
        }
        let is = (stat.st_dev, stat.st_ino);
        self.mounts.retain(|mount| mount.path != path);
        self.mounts.push(Mount {
            path: path.clone(),
            is,
            asked: Some(Instant::now()),
            runs: false,
        });
        if !self.folders.contains_key(&path) {
            self.hold_all(path, folder);
        }
        Ok(())
    }

    /// Those nearest to the top first: they are the likelier to be watched, if there is no
    /// room for all.
    fn hold_all(&mut self, path: PathBuf, folder: OwnedFd) {
        let mut level = vec![(path, folder)];
        while !level.is_empty() {
            let each = level.len().div_ceil(AT_ONCE);
            let below = std::thread::scope(|scope| {
                let parts: Vec<_> = level
                    .chunks(each)
                    .map(|part| scope.spawn(|| part.iter().flat_map(below).collect::<Vec<_>>()))
                    .collect();
                let parts = parts.into_iter().filter_map(|part| part.join().ok());
                parts.flatten().collect::<Vec<_>>()
            });
            for (path, folder) in level {
                if self.folders.len() >= self.most {
                    if !self.is_full {
                        log!(
                            "more than {} folders are mounted: changes in others, such as {}, \
                             are not heard",
                            self.most,
                            path.display()
                        );
                    }
                    self.is_full = true;
                    return;
                }
                self.folders.insert(path, folder);
            }
            level = below;
        }
    }

    fn let_go(&mut self, path: &Path) {
        let all: Vec<_> = self
            .folders
            .range(path.to_owned()..)
            .map(|(held, _)| held)
            .take_while(|held| held.starts_with(path))
            .cloned()
            .collect();
        for path in all {
            self.folders.remove(&path);
            self.is_full = false;
        }
    }

    fn follow(&mut self, paths: &[String]) {
        if self.mounts.is_empty() {
            return;
        }
        for path in paths.iter().map(Path::new) {
            match self.find(path, OFlags::NOFOLLOW) {
                Ok((file, place)) => self.see(file, place),
                Err(_) => {
                    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
                        continue;
                    };
                    if let Ok((_, parent)) = self.find(parent, OFlags::empty()) {
                        self.let_go(&parent.join(name));
                    }
                }
            }
        }
    }

    /// Something that changed, which may be a folder that was not there.
    fn see(&mut self, file: OwnedFd, path: PathBuf) {
        let identity = |file: &OwnedFd| fstat(file).map(|stat| (stat.st_dev, stat.st_ino));
        let is_folder = fstat(&file)
            .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Directory);
        let before = self.folders.get(&path).map(identity);
        if before.is_some() && is_folder && before == Some(identity(&file)) {
            return;
        }
        if before.is_some() {
            self.let_go(&path);
        }
        if is_folder && self.is_wanted(&path) {
            self.hold_all(path, file);
        }
    }

    /// Whether a container mounts it, and not in a folder that is left out.
    fn is_wanted(&self, path: &Path) -> bool {
        self.mounts.iter().any(|mount| {
            path.strip_prefix(&mount.path)
                .is_ok_and(|rest| !rest.iter().any(is_left_out))
        })
    }

    fn keep<'a>(&mut self, sources: impl Iterator<Item = &'a str>) {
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
        let mut folders = std::mem::take(&mut self.folders);
        folders.retain(|path, _| self.is_wanted(path));
        self.is_full &= folders.len() >= self.most;
        self.folders = folders;
    }
}

fn is_left_out(name: &OsStr) -> bool {
    LEFT_OUT.iter().any(|out| name.as_bytes() == out.as_bytes())
}

/// The folders in one, but for links to some.
fn below((path, folder): &(PathBuf, OwnedFd)) -> Vec<(PathBuf, OwnedFd)> {
    let read = || -> io::Result<Vec<_>> {
        let to_read = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let to_hold = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut below = Vec::new();
        for entry in Dir::new(openat(folder, ".", to_read, Mode::empty())?)? {
            let entry = entry?;
            let name = OsStr::from_bytes(entry.file_name().to_bytes());
            let may_be = matches!(entry.file_type(), FileType::Directory | FileType::Unknown);
            if !may_be || name == "." || name == ".." || is_left_out(name) {
                continue;
            }
            // One that is gone since, or may not be opened, is nobody's to watch.
            if let Ok(folder) = openat(folder, name, to_hold, Mode::empty()) {
                below.push((path.join(name), folder));
            }
        }
        Ok(below)
    };
    read().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(host: &Path, most: usize) -> Held {
        Held::new(host.canonicalize().expect("is there"), most).expect("opens")
    }

    fn names(held: &Held) -> Vec<&str> {
        held.folders
            .keys()
            .filter_map(|path| path.to_str())
            .collect()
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
        let mut held = held(host, 100);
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
        let mut held = held(host.path(), 100);
        held.hold("/app").expect("holds");
        // It has yet to run, while others do.
        held.keep(["/app-2"].into_iter());
        assert_eq!(names(&held), ["/app", "/app/src"]);
        held.keep(["/app", "/app-2"].into_iter());
        held.hold("/app-2").expect("holds");
        held.keep(["/app-2"].into_iter());
        assert_eq!(names(&held), ["/app-2"]);
        held.keep(std::iter::empty());
        assert!(held.folders.is_empty() && held.mounts.is_empty());
    }

    #[test]
    fn no_more_than_the_most() {
        let host = tempfile::tempdir().expect("temporary folder");
        make(host.path(), &["app/a/deep", "app/b/deep", "app/c"]);
        let mut held = held(host.path(), 4);
        held.hold("/app").expect("holds");
        // Those nearest to the top.
        assert_eq!(names(&held), ["/app", "/app/a", "/app/b", "/app/c"]);
        assert!(held.is_full);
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
