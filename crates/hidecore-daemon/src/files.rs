//! File events (ADR 0015): the Mac's changes to what the containers mount
//! reach the watchers inside them.
//!
//! The guest's feed says which host folders and files the containers mount;
//! they are watched here, and nothing else. Changes are gathered for
//! [`GATHER`], mapped back to the paths the containers mounted, and sent to
//! the agent, which makes the guest's kernel raise an event for each.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hidecore_core::guest::{AGENT_PORT, AgentMessage, HostMessage};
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
    let mut mounts: Vec<Mount> = Vec::new();
    let mut sent: HashMap<PathBuf, Sent> = HashMap::new();
    loop {
        tokio::select! {
            changed = wanted.changed() => {
                if changed.is_err() {
                    return;
                }
                let sources = wanted.borrow_and_update().clone();
                rewatch(&mut watcher, &mut mounts, &sources);
            }
            Some(first) = events.recv() => {
                let mut batch = vec![first];
                let deadline = tokio::time::Instant::now() + GATHER;
                while let Ok(Some(event)) = tokio::time::timeout_at(deadline, events.recv()).await {
                    batch.push(event);
                }
                sent.retain(|_, sent| sent.at.elapsed() < ECHO);
                let changed = real_changes(&batch, &mut sent, stamp);
                let paths = map_back(&changed, &mounts);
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

/// Watches what is mounted now, and stops watching the rest.
fn rewatch(watcher: &mut impl Watcher, mounts: &mut Vec<Mount>, sources: &[String]) {
    let now: Vec<Mount> = sources
        .iter()
        .filter_map(|source| {
            let real = Path::new(source).canonicalize().ok()?;
            let file = !real.is_dir();
            Some(Mount {
                source: source.clone(),
                real,
                file,
            })
        })
        .collect();
    let (before, after) = (watches(mounts), watches(&now));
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
    *mounts = now;
}

/// The folders to watch, and whether with everything below: a mounted folder
/// itself, a mounted file through its folder. One path is watched once, so a
/// file mounted along with its folder must not narrow the folder's watch.
fn watches(mounts: &[Mount]) -> BTreeMap<PathBuf, bool> {
    let mut watches = BTreeMap::new();
    for mount in mounts {
        let path = if mount.file {
            mount.real.parent().unwrap_or(&mount.real)
        } else {
            &mount.real
        };
        *watches.entry(path.to_owned()).or_insert(false) |= !mount.file;
    }
    watches
}

/// What a path is like on the Mac: what an edit, a `chmod`, a `touch`, a
/// removal or a rename changes. Not its change time, which the guest's own
/// `chmod` moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    modified: (i64, i64),
    size: u64,
    inode: u64,
    mode: u32,
}

fn stamp(path: &Path) -> Option<Stamp> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    Some(Stamp {
        modified: (metadata.mtime(), metadata.mtime_nsec()),
        size: metadata.size(),
        inode: metadata.ino(),
        mode: metadata.mode(),
    })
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
    stamp: impl Fn(&Path) -> Option<Stamp>,
) -> BTreeSet<PathBuf> {
    let mut paths = BTreeSet::new();
    for event in events {
        if matches!(event.kind, EventKind::Access(_)) {
            continue;
        }
        for path in &event.paths {
            if paths.contains(path) {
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

/// The changed paths as the containers mounted them.
fn map_back(changed: &BTreeSet<PathBuf>, mounts: &[Mount]) -> Vec<String> {
    let mut paths = BTreeSet::new();
    for path in changed {
        for mount in mounts {
            if mount.file {
                if *path == mount.real {
                    paths.insert(mount.source.clone());
                }
            } else if let Ok(rest) = path.strip_prefix(&mount.real) {
                let inside = Path::new(&mount.source).join(rest);
                paths.insert(inside.to_string_lossy().into_owned());
            }
        }
    }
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

    use notify::event::{ModifyKind, RemoveKind};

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
                inode: 7,
                mode: 0o100_644,
            })
        };
        let edit = [event(EventKind::Modify(ModifyKind::Any), "/p/a.js")];
        let mut sent = HashMap::new();
        assert_eq!(real_changes(&edit, &mut sent, stamp).len(), 1);
        // The echo of the guest's chmod: the same stamp, whatever the flags.
        assert!(real_changes(&edit, &mut sent, stamp).is_empty());
        modified.set(2);
        assert_eq!(real_changes(&edit, &mut sent, stamp).len(), 1);
        let removed = [event(EventKind::Remove(RemoveKind::File), "/p/gone.js")];
        assert_eq!(real_changes(&removed, &mut sent, stamp).len(), 1);
        assert!(real_changes(&removed, &mut sent, stamp).is_empty());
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
        for mounts in [[folder.clone(), file.clone()], [file.clone(), folder]] {
            assert_eq!(watches(&mounts), BTreeMap::from([("/p".into(), true)]));
        }
        assert_eq!(watches(&[file]), BTreeMap::from([("/p".into(), false)]));
    }

    #[test]
    fn maps_back_to_the_mounted_paths() {
        let mounts = [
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
        let changed = BTreeSet::from([
            PathBuf::from("/private/tmp/project/src/index.js"),
            PathBuf::from("/Users/someone/.npmrc"),
            PathBuf::from("/Users/someone/.zshrc"),
            PathBuf::from("/private/tmp/projectile/x"),
        ]);
        assert_eq!(
            map_back(&changed, &mounts),
            ["/Users/someone/.npmrc", "/tmp/project/src/index.js"]
        );
    }
}
