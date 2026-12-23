//! File events (ADR 0015): the Mac's changes to what the containers mount and
//! the machines watch reach the watchers inside them.
//!
//! The guest's feed says which host folders and files the containers mount,
//! and which folders programs in machines watch (ADR 0023, 4): a machine has
//! the whole home, which is too much to follow. They are watched here, and
//! nothing else. Changes are gathered for
//! [`GATHER`], mapped back to the paths the containers mounted, and sent to
//! the agent, which makes the guest's kernel raise an event for each.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hidecore_core::drives;
use hidecore_core::guest::{AGENT_PORT, AgentMessage, HostMessage};
use hidecore_platform::files::Stamp;
use notify::event::ModifyKind;
use notify::{Event, EventKind, RecursiveMode, Watcher};
use tokio::sync::mpsc;

use crate::agent::Agent;
use crate::engine::{Backend, Engine};

/// How long changes are gathered into one batch: an editor's save is often a
/// write, a rename and a metadata change.
const GATHER: Duration = Duration::from_millis(20);
/// How long what a path was like when it was sent is kept: its echo comes
/// back within milliseconds.
const ECHO: Duration = Duration::from_secs(60);
/// The most paths sent in one request.
const BATCH: usize = 1000;

/// What is to be followed, by the host's paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mounts {
    /// Files, and folders with all that is below them.
    pub mounted: Vec<String>,
    /// Folders with what is in them, but not with what is below that.
    pub folders: Vec<String>,
}

/// What of it is there, by where it really is.
#[derive(Debug, Default)]
struct Followed {
    mounts: Vec<Mount>,
    /// The folders by themselves, with the paths they are asked by.
    folders: HashMap<PathBuf, BTreeSet<String>>,
}

/// A host path a container mounts, and where the Mac really has it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Mount {
    /// As the container named it: `/tmp/x`, a path through a symlink.
    source: String,
    /// Resolved: `/private/tmp/x`, the symlink's target. FSEvents reports
    /// these.
    real: PathBuf,
    file: bool,
}

/// Follows the mounts and forwards their changes, for as long as the daemon
/// runs.
pub async fn forward<B: Backend>(engine: Arc<Engine<B>>) {
    let (sender, mut events) = mpsc::unbounded_channel::<Event>();
    let watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        if let Ok(event) = event {
            let _ = sender.send(event);
        }
    });
    let mut watcher = match watcher {
        Ok(watcher) => watcher,
        Err(error) => {
            log!("file events: {error}");
            return;
        }
    };
    let mut wanted = engine.mounts();
    let mut followed = Followed::default();
    let mut sent: HashMap<PathBuf, Sent> = HashMap::new();
    loop {
        tokio::select! {
            changed = wanted.changed() => {
                if changed.is_err() {
                    return;
                }
                let wanted = wanted.borrow_and_update().clone();
                rewatch(&mut watcher, &mut followed, &wanted);
            }
            Some(first) = events.recv() => {
                let mut batch = vec![first];
                let deadline = tokio::time::Instant::now() + GATHER;
                while let Ok(Some(event)) = tokio::time::timeout_at(deadline, events.recv()).await {
                    batch.push(event);
                }
                sent.retain(|_, sent| sent.at.elapsed() < ECHO);
                let asked = |path: &Path| !followed.asked(path).is_empty();
                let changed = real_changes(&batch, &mut sent, asked, Stamp::of);
                let paths = map_back(&changed, &followed);
                if paths.is_empty() {
                    continue;
                }
                if let Err(error) = send(&engine, paths).await {
                    log!("file events: {error}");
                }
            }
        }
    }
}

/// Where this computer has what the guest calls `source`: on Windows it is under another
/// name there.
fn here(source: &str) -> Option<PathBuf> {
    if cfg!(windows) {
        drives::out_of_box(source).map(PathBuf::from)
    } else {
        Some(source.into())
    }
}

/// Watches what is wanted now, and stops watching the rest.
fn rewatch(watcher: &mut impl Watcher, followed: &mut Followed, wanted: &Mounts) {
    let mounts = wanted
        .mounted
        .iter()
        .filter_map(|source| {
            let real = here(source)?.canonicalize().ok()?;
            let file = !real.is_dir();
            Some(Mount {
                source: source.clone(),
                real,
                file,
            })
        })
        .collect();
    let mut now = Followed {
        mounts,
        folders: HashMap::new(),
    };
    for source in &wanted.folders {
        if let Some(Ok(real)) = here(source).map(|here| here.canonicalize()) {
            now.folders.entry(real).or_default().insert(source.clone());
        }
    }
    let (before, after) = (watches(followed), watches(&now));
    for (path, recursive) in &before {
        if after.get(path) != Some(recursive) {
            let _ = watcher.unwatch(path);
        }
    }
    for (path, recursive) in &after {
        if before.get(path) == Some(recursive) {
            continue;
        }
        let mode = if *recursive {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        if let Err(error) = watcher.watch(path, mode) {
            log!("cannot watch {}: {error}", path.display());
        }
    }
    *followed = now;
}

/// The folders to watch, and whether with everything below: a mounted folder
/// itself, a mounted file through its folder. One path is watched once, so a
/// file mounted along with its folder must not narrow the folder's watch.
///
/// A program that watches a project watches each of its folders. They become
/// one watch at the top: every one of FSEvents' own begins them all anew.
fn watches(followed: &Followed) -> BTreeMap<PathBuf, bool> {
    let mut watches = BTreeMap::new();
    for mount in &followed.mounts {
        let path = if mount.file {
            mount.real.parent().unwrap_or(&mount.real)
        } else {
            &mount.real
        };
        *watches.entry(path.to_owned()).or_insert(false) |= !mount.file;
    }
    for folder in followed.folders.keys() {
        watches.entry(folder.clone()).or_insert(false);
    }
    // In order, so what holds others comes right before them.
    let mut tops: BTreeMap<PathBuf, bool> = BTreeMap::new();
    let mut top: Option<PathBuf> = None;
    for (path, recursive) in watches {
        match &top {
            Some(top) if path.starts_with(top) => {
                tops.insert(top.clone(), true);
            }
            _ => {
                top = Some(path.clone());
                tops.insert(path, recursive);
            }
        }
    }
    tops
}

/// What a path was like when it was last sent.
struct Sent {
    stamp: Option<Stamp>,
    at: Instant,
}

/// The paths the events name whose stamp moved since they were last sent.
/// FSEvents reports the guest's own `chmod` back, often with every flag the
/// path had before: the stamp, not the flags, tells it apart.
fn real_changes(
    events: &[Event],
    sent: &mut HashMap<PathBuf, Sent>,
    asked: impl Fn(&Path) -> bool,
    stamp: impl Fn(&Path) -> Option<Stamp>,
) -> BTreeSet<PathBuf> {
    let mut paths = BTreeSet::new();
    for event in events {
        if matches!(event.kind, EventKind::Access(_)) || is_of_what_is_in_it(event) {
            continue;
        }
        for path in &event.paths {
            // A watch is wider than what is asked for.
            if paths.contains(path) || !asked(path) {
                continue;
            }
            let now = stamp(path);
            if sent.get(path).is_some_and(|before| before.stamp == now) {
                continue;
            }
            sent.insert(
                path.clone(),
                Sent {
                    stamp: now,
                    at: Instant::now(),
                },
            );
            paths.insert(path.clone());
        }
    }
    paths
}

/// Windows says of a folder that it changed whenever something in it did, which is told by
/// itself. The folder's own event comes together with the file's, and chokidar 6 then misses
/// some of the file's, as seen in trials and not traced in chokidar.
fn is_of_what_is_in_it(event: &Event) -> bool {
    cfg!(windows)
        && event.kind == EventKind::Modify(ModifyKind::Any)
        && event.paths.iter().all(|path| path.is_dir())
}

impl Followed {
    /// A path of the Mac's as the containers mounted it, and as the machines
    /// have it; none if nobody follows it.
    fn asked(&self, path: &Path) -> BTreeSet<String> {
        let mut paths = BTreeSet::new();
        if let Some(sources) = self.folders.get(path) {
            paths.extend(sources.iter().cloned());
        }
        let below = |source: &str, rest: &Path| {
            let inside = Path::new(source).join(rest);
            let inside = inside.to_string_lossy();
            // It is a path there, in Linux.
            if cfg!(windows) {
                inside.replace('\\', "/")
            } else {
                inside.into_owned()
            }
        };
        if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
            && let Some(sources) = self.folders.get(parent)
        {
            paths.extend(sources.iter().map(|source| below(source, name.as_ref())));
        }
        for mount in &self.mounts {
            if mount.file {
                if *path == mount.real {
                    paths.insert(mount.source.clone());
                }
            } else if let Ok(rest) = path.strip_prefix(&mount.real) {
                paths.insert(below(&mount.source, rest));
            }
        }
        paths
    }
}

/// The changed paths as those who follow them know them.
fn map_back(changed: &BTreeSet<PathBuf>, followed: &Followed) -> Vec<String> {
    let paths: BTreeSet<_> = changed
        .iter()
        .flat_map(|path| followed.asked(path))
        .collect();
    paths.into_iter().collect()
}

/// Hands the paths to the agent. A change counts as use: it resumes a frozen
/// VM, and never starts a stopped one.
async fn send<B: Backend>(engine: &Arc<Engine<B>>, paths: Vec<String>) -> io::Result<()> {
    let _activity = engine.activity();
    let Some(stream) = engine.connect_up(AGENT_PORT).await? else {
        return Ok(());
    };
    let mut agent = Agent::greet(stream).await?;
    for chunk in paths.chunks(BATCH) {
        match agent
            .ask(&HostMessage::FileChanges {
                paths: chunk.to_vec(),
            })
            .await?
        {
            AgentMessage::Done => {}
            AgentMessage::Error { message } => return Err(io::Error::other(message)),
            other => return Err(io::Error::other(format!("unexpected {other:?}"))),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use notify::event::RemoveKind;

    use super::*;

    fn event(kind: EventKind, path: &str) -> Event {
        Event::new(kind).add_path(PathBuf::from(path))
    }

    #[test]
    fn drops_the_echo_not_the_next_edit() {
        let modified = Cell::new(1);
        let stamp = |path: &Path| {
            (path != Path::new("/p/gone.js")).then(|| Stamp {
                modified: (modified.get(), 0),
                size: 1,
                identity: 7,
                kind: 0o100_644,
            })
        };
        let edit = [event(EventKind::Modify(ModifyKind::Any), "/p/a.js")];
        let mut sent = HashMap::new();
        assert_eq!(real_changes(&edit, &mut sent, |_| true, stamp).len(), 1);
        // The echo of the guest's chmod: the same stamp, whatever the flags.
        assert!(real_changes(&edit, &mut sent, |_| true, stamp).is_empty());
        modified.set(2);
        assert_eq!(real_changes(&edit, &mut sent, |_| true, stamp).len(), 1);
        let removed = [event(EventKind::Remove(RemoveKind::File), "/p/gone.js")];
        assert_eq!(real_changes(&removed, &mut sent, |_| true, stamp).len(), 1);
        assert!(real_changes(&removed, &mut sent, |_| true, stamp).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_path_of_the_box_is_watched_where_it_is() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("some code");
        std::fs::create_dir(&folder).unwrap();
        let source = drives::into_box(&folder.to_string_lossy()).unwrap();
        let wanted = Mounts {
            mounted: vec![source.clone()],
            folders: vec![source.clone()],
        };
        let mut followed = Followed::default();
        rewatch(&mut notify::NullWatcher, &mut followed, &wanted);
        let real = folder.canonicalize().unwrap();
        assert_eq!(watches(&followed), BTreeMap::from([(real.clone(), true)]));
        let changed = BTreeSet::from([real.join("src").join("a.js")]);
        let changed = map_back(&changed, &followed);
        assert_eq!(changed, [format!("{source}/src/a.js")]);
    }

    #[test]
    fn a_mounted_file_does_not_narrow_its_folder() {
        let mount = |real: &str, file| Mount {
            source: real.into(),
            real: real.into(),
            file,
        };
        let folder = mount("/p", false);
        let file = mount("/p/one.conf", true);
        let watches = |mounts: &[Mount]| {
            let mounts = mounts.to_vec();
            watches(&Followed {
                mounts,
                ..Followed::default()
            })
        };
        for mounts in [[folder.clone(), file.clone()], [file.clone(), folder]] {
            assert_eq!(watches(&mounts), BTreeMap::from([("/p".into(), true)]));
        }
        assert_eq!(watches(&[file]), BTreeMap::from([("/p".into(), false)]));
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_did_not_change_with_what_is_in_it() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("src");
        let file = folder.join("a.js");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(&file, "1").unwrap();
        let told = |kind, path: &Path| {
            let events = [Event::new(kind).add_path(path.to_owned())];
            !real_changes(&events, &mut HashMap::new(), |_| true, Stamp::of).is_empty()
        };
        let modified = EventKind::Modify(ModifyKind::Any);
        assert!(told(modified, &file));
        assert!(!told(modified, &folder));
        let made = EventKind::Create(notify::event::CreateKind::Any);
        assert!(told(made, &folder));
    }

    #[test]
    fn the_folders_a_machine_watches() {
        let folders = ["/h", "/h/app", "/h/app/src", "/x/app-2", "/x/app"];
        let followed = Followed {
            mounts: Vec::new(),
            folders: folders
                .iter()
                .map(|&path| (path.into(), BTreeSet::from([path.to_owned()])))
                .collect(),
        };
        // One for all that is below another.
        assert_eq!(
            watches(&followed),
            BTreeMap::from([
                ("/h".into(), true),
                ("/x/app".into(), false),
                ("/x/app-2".into(), false)
            ])
        );
        let asked = |path: &str| followed.asked(Path::new(path)).into_iter().next();
        assert_eq!(asked("/h/app/src/a.js").as_deref(), Some("/h/app/src/a.js"));
        assert_eq!(asked("/h/app").as_deref(), Some("/h/app"));
        assert_eq!(asked("/h/.zshrc").as_deref(), Some("/h/.zshrc"));
        // Below a folder that nobody watches.
        assert_eq!(asked("/h/app/node_modules/x/index.js"), None);
        assert_eq!(asked("/h/Library/x"), None);
    }

    #[test]
    fn maps_back_to_the_mounted_paths() {
        let mounts = vec![
            Mount {
                source: "/tmp/project".into(),
                real: "/private/tmp/project".into(),
                file: false,
            },
            Mount {
                source: "/Users/someone/.npmrc".into(),
                real: "/Users/someone/.npmrc".into(),
                file: true,
            },
        ];
        let followed = Followed {
            mounts,
            ..Followed::default()
        };
        let changed = BTreeSet::from([
            PathBuf::from("/private/tmp/project/src/index.js"),
            PathBuf::from("/Users/someone/.npmrc"),
            PathBuf::from("/Users/someone/.zshrc"),
            PathBuf::from("/private/tmp/projectile/x"),
        ]);
        assert_eq!(
            map_back(&changed, &followed),
            ["/Users/someone/.npmrc", "/tmp/project/src/index.js"]
        );
    }
}
