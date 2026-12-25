//! The VM's folders that a machine sees (ADR 0023, 1 and 4).
//!
//! They are mounted by *outside*, with the VM's rights, before the machine's
//! namespaces are made. The kernel holds a machine's root to what comes to it
//! that way: it cannot make a read-only mount writable, nor take a mount off
//! another to see what is under it. What *inside* mounts by itself, that root
//! can undo.
//!
//! So whatever limits another folder is mounted on it here: a read-only folder in
//! a writable one, and the empty one over hideCore's own.
//!
//! The paths come from the host, where a machine may have put a link: they are
//! resolved among the host's folders and lead nowhere else in the VM. Which
//! folder is in which goes by what they are, not by their names: the Mac's disk
//! takes `.HideCore` for `.hidecore`.

use std::fs;
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};

use hidecore_core::machine::Share;
use hidecore_guest::root::Root;
use rustix::fs::{FileType, Mode, OFlags, fstat, open};
use rustix::mount::{MountFlags, MoveMountFlags, OpenTreeFlags, move_mount, open_tree};
use serde::{Deserialize, Serialize};

use crate::init::mount_fs;
use crate::sys;

const FOLDER: OFlags = OFlags::PATH.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);

/// Where a folder waits for *inside*, and where in the machine it goes.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gift {
    pub place: PathBuf,
    pub target: String,
}

/// What a machine may do in a folder that it gets.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Limit {
    None,
    /// It changes nothing, in any mount of it.
    ReadOnly,
    /// It changes nothing in the folder itself, and sees what the VM mounts there later.
    Follows,
}

impl Limit {
    fn read_only(read_only: bool) -> Self {
        if read_only {
            Self::ReadOnly
        } else {
            Self::None
        }
    }
}

/// The folder where gifts wait.
pub struct Table {
    folder: PathBuf,
    pub gifts: Vec<Gift>,
}

/// A folder of the host's, as the VM has it.
struct Found {
    folder: OwnedFd,
    /// It and those above it, from the inside out: which each is, and the way
    /// from there to it.
    line: Vec<(Id, PathBuf)>,
}

/// The file system and the number of a folder in it.
type Id = (u64, u64);

impl Found {
    /// Looks for `path` among the host's folders, which are in `host`.
    fn find(host: &Path, path: &str) -> io::Result<Option<Self>> {
        let root = Root::at(host)?;
        let folder = match root.open(path, FOLDER, Mode::empty()) {
            Ok(folder) => folder,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let real = fs::read_link(at(&folder))?;
        let real = real.strip_prefix(host).map_err(io::Error::other)?;
        let mut line = Vec::new();
        for above in real.ancestors() {
            let id = if above == real {
                id(&folder)?
            } else {
                id(&root.open(&format!("/{}", text(above)?), FOLDER, Mode::empty())?)?
            };
            let way = real.strip_prefix(above).expect("one above it");
            line.push((id, way.to_owned()));
        }
        Ok(Some(Self { folder, line }))
    }

    fn id(&self) -> Id {
        self.line[0].0
    }

    /// The way from `outer` to it, if it is somewhere in there.
    fn way_from(&self, outer: &Self) -> Option<&Path> {
        let above = self.line[1..].iter().find(|(id, _)| *id == outer.id());
        above.map(|(_, way)| way.as_path())
    }

    fn is_in_or_is(&self, outer: &Self) -> bool {
        self.id() == outer.id() || self.way_from(outer).is_some()
    }
}

fn id(folder: &OwnedFd) -> io::Result<Id> {
    let stat = fstat(folder)?;
    Ok((stat.st_dev, stat.st_ino))
}

fn text(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| io::Error::other(format!("{} is not text", path.display())))
}

/// A path to what is open, wherever it was found.
fn at(folder: &OwnedFd) -> String {
    format!("/proc/self/fd/{}", folder.as_raw_fd())
}

impl Table {
    pub fn new(folder: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&folder)?;
        Ok(Self {
            folder,
            gifts: Vec::new(),
        })
    }

    /// Adds a folder of the VM's own, or a file.
    pub fn add(&mut self, source: &Path, target: &str, read_only: bool) -> io::Result<()> {
        let source = open(source, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())?;
        self.put(&source, target, Limit::read_only(read_only))?;
        Ok(())
    }

    /// Adds a folder of the VM's own in which files are mounted, and taken away again, while the
    /// machine runs. The machine changes nothing in the folder; each file is as it is.
    pub fn add_what_changes(&mut self, source: &Path, target: &str) -> io::Result<()> {
        let source = open(source, FOLDER, Mode::empty())?;
        self.put(&source, target, Limit::Follows)?;
        Ok(())
    }

    fn put(&mut self, source: &OwnedFd, target: &str, limit: Limit) -> io::Result<PathBuf> {
        let place = self.folder.join(self.gifts.len().to_string());
        if FileType::from_raw_mode(fstat(source)?.st_mode).is_dir() {
            fs::create_dir(&place)?;
        } else {
            fs::write(&place, "")?;
        }
        let on = open(&place, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())?;
        attach(source, &on, limit)?;
        self.gifts.push(Gift {
            place: place.clone(),
            target: target.to_owned(),
        });
        Ok(place)
    }

    /// Adds the host's folders, found in `host`, without those in `hidden`.
    /// Returns what is to be said about folders that are not there.
    pub fn add_shares(
        &mut self,
        host: &Path,
        shares: &[Share],
        hidden: &[String],
    ) -> io::Result<Vec<String>> {
        let mut said = Vec::new();
        let mut covered: Vec<Found> = Vec::new();
        for path in hidden {
            // Its two names may lead to the same.
            covered.extend(
                Found::find(host, path)?
                    .filter(|found| covered.iter().all(|other| other.id() != found.id())),
            );
        }
        let mut given: Vec<(Share, Found)> = Vec::new();
        for share in shares {
            // One that is there twice is as limited as either says.
            if let Some((same, _)) = given.iter_mut().find(|(one, _)| one.path == share.path) {
                same.read_only |= share.read_only;
                continue;
            }
            let Some(found) = Found::find(host, &share.path)? else {
                said.push(format!("{} is not shared with hideCore", share.path));
                continue;
            };
            if covered.iter().any(|hidden| found.is_in_or_is(hidden)) {
                said.push(format!(
                    "{} is hideCore's own, which no machine sees",
                    share.path
                ));
                continue;
            }
            given.push((share.clone(), found));
        }
        // Outer ones first, so that each is mounted on what is there already.
        given.sort_by_key(|(_, found)| found.line.len());

        for (share, found) in &given {
            let has_it = |(outer, folder): &(Share, Found)| {
                let way = found.way_from(folder);
                way.is_some_and(|way| Path::new(&outer.path).join(way) == Path::new(&share.path))
            };
            if given.iter().any(has_it) {
                continue;
            }
            let place = self.put(
                &found.folder,
                &share.path,
                Limit::read_only(share.read_only),
            )?;
            let place = Root::at(&place)?;
            let on = |way: &Path| place.open(&format!("/{}", text(way)?), FOLDER, Mode::empty());
            for (inner, folder) in &given {
                if let Some(way) = folder.way_from(found) {
                    attach(&folder.folder, &on(way)?, Limit::read_only(inner.read_only))?;
                }
            }
            for hidden in &covered {
                if let Some(way) = hidden.way_from(found) {
                    cover(&on(way)?)?;
                }
            }
        }
        // As they are put into the machine: outer ones first here too.
        self.gifts.sort_by_key(|gift| gift.target.len());
        Ok(said)
    }
}

/// Mounts `source`, with what is mounted in it, on the folder `on`.
fn attach(source: &OwnedFd, on: &OwnedFd, limit: Limit) -> io::Result<()> {
    let tree = open_tree(
        source,
        "",
        OpenTreeFlags::OPEN_TREE_CLONE
            | OpenTreeFlags::OPEN_TREE_CLOEXEC
            | OpenTreeFlags::AT_RECURSIVE
            | OpenTreeFlags::AT_EMPTY_PATH,
    )?;
    match limit {
        Limit::None => {}
        Limit::ReadOnly => sys::read_only(tree.as_fd())?,
        Limit::Follows => sys::read_only_itself(tree.as_fd())?,
    }
    Ok(move_mount(
        &tree,
        "",
        on,
        "",
        MoveMountFlags::MOVE_MOUNT_F_EMPTY_PATH | MoveMountFlags::MOVE_MOUNT_T_EMPTY_PATH,
    )?)
}

/// Puts an empty folder over one that a machine is not to see.
fn cover(hidden: &OwnedFd) -> io::Result<()> {
    let limits = MountFlags::RDONLY | MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC;
    mount_fs("tmpfs", &at(hidden), "tmpfs", limits, "mode=0555,size=4k")
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use rustix::mount::{MountPropagationFlags, mount_change};
    use rustix::thread::UnshareFlags;

    use super::*;

    /// Runs in a process of its own, which gives up its namespaces: this very
    /// test again.
    const ATTACK: &str = "HIDECORE_TEST_ATTACK";

    /// What a machine's root tries, in namespaces as a machine has them. `$1` is
    /// where the gifts wait, `ok` and `no` say what each has to come to.
    const SCRIPT: &str = r#"
        fail() { echo "FAILED: $*"; bad=1; }
        ok() { sh -c "$*" >/dev/null 2>&1 || fail "$*"; }
        no() { if sh -c "$*" >/dev/null 2>&1; then fail "not refused: $*"; fi; }
        given=$1; m=$2; bad=
        mkdir -p $m/ro $m/rw $m/mix $m/b $m/net
        mount --rbind $given/0 $m/net
        mount --rbind $given/1 $m/mix
        mount --rbind $given/2 $m/ro
        mount --rbind $given/3 $m/rw

        # Read-only, whatever is tried, also where the limit is in a writable one.
        for path in $m/net $m/ro $m/rw/project; do
            no "echo x > $path/file"
            no "mount -o remount,rw,bind $path; echo x > $path/file"
            for how in --bind --rbind; do
                no "mount $how $path $m/b && mount -o remount,rw,bind $m/b && echo x > $m/b/file"
                umount -l $m/b 2>/dev/null
            done
            no "unshare -m sh -c 'mount -o remount,rw,bind $path; echo x > $path/file'"
            no "unshare -Urm sh -c 'mount -o remount,rw,bind $path; echo x > $path/file'"
        done
        for how in '' -l; do
            no "umount $how $m/rw/project && echo x > $m/rw/project/file"
            no "unshare -m sh -c 'umount $how $m/rw/project && echo x > $m/rw/project/file'"
        done
        no "mount --bind $m/rw $m/b && echo x > $m/b/project/file"
        umount -l $m/b 2>/dev/null
        no "mount --rbind $m/rw $m/b && echo x > $m/b/project/file"
        umount -l $m/b 2>/dev/null

        # As it was chosen for each.
        ok "echo x > $m/rw/file"
        ok "echo x > $m/mix/project/file"
        no "echo x > $m/mix/file"

        # hideCore's own folder is empty in all of them.
        for home in $m/ro $m/rw $m/mix; do
            ok "test -d $home/.hidecore"
            no "cat $home/.hidecore/secret"
            for how in '' -l; do
                no "umount $how $home/.hidecore && cat $home/.hidecore/secret"
                no "unshare -m sh -c 'umount $how $home/.hidecore && cat $home/.hidecore/secret'"
            done
            for how in --bind --rbind; do
                no "mount $how $home $m/b && cat $m/b/.hidecore/secret"
                no "umount -l $m/b/.hidecore && cat $m/b/.hidecore/secret"
                umount -l $m/b 2>/dev/null
            done
            no "mv $home/.hidecore $home/other && cat $home/other/secret"
            no "rmdir $home/.hidecore"
        done
        ok "mv $m/rw/above $m/rw/moved"
        no "cat $m/rw/moved/data/secret"
        no "cat $m/rw/link/secret"
        test -z "$bad" && echo "all held"
    "#;

    fn share(path: &str, read_only: bool) -> Share {
        Share {
            path: path.to_owned(),
            read_only,
        }
    }

    /// The host's folders for the tests.
    fn host(folder: &Path) -> PathBuf {
        let host = folder.canonicalize().unwrap().join("host");
        for home in ["ro", "rw", "mix"] {
            let home = host.join(home);
            for inner in ["project", ".hidecore"] {
                fs::create_dir_all(home.join(inner)).unwrap();
                fs::write(home.join(inner).join("file"), "").unwrap();
            }
            fs::write(home.join(".hidecore/secret"), "").unwrap();
            fs::write(home.join("file"), "").unwrap();
        }
        fs::create_dir_all(host.join("rw/above/data")).unwrap();
        fs::write(host.join("rw/above/data/secret"), "").unwrap();
        // As the host has it: absolute, among its own folders.
        std::os::unix::fs::symlink("/rw/above/data", host.join("rw/link")).unwrap();
        // Of the VM's, not of the host's.
        std::os::unix::fs::symlink(folder, host.join("rw/out")).unwrap();
        host
    }

    #[test]
    fn the_machines_root_undoes_nothing() {
        if let Some(folder) = std::env::var_os(ATTACK) {
            attack(Path::new(&folder));
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture"])
            .arg("machine::gifts::tests::the_machines_root_undoes_nothing")
            .env(ATTACK, folder.path())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        if said.contains("no namespaces here") {
            eprintln!("skipped: this system lets nobody make namespaces");
            return;
        }
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains("all held"), "{said}\n{errors}");
    }

    fn attack(folder: &Path) {
        let ours = UnshareFlags::NEWNS;
        let entered = match rustix::process::getuid().is_root() {
            true => sys::unshare(ours),
            false => return println!("no namespaces here"),
        };
        if entered.is_err() {
            return println!("no namespaces here");
        }
        let private = MountPropagationFlags::DOWNSTREAM | MountPropagationFlags::REC;
        mount_change("/", private).unwrap();
        let host = host(folder);
        let vm = folder.join("network");
        fs::create_dir(&vm).unwrap();
        fs::write(vm.join("file"), "").unwrap();

        let mut table = Table::new(folder.join("given")).unwrap();
        table.add(&vm, "/net", true).unwrap();
        let shares = [
            share("/rw", false),
            share("/rw/project", true),
            share("/mix/project", false),
            share("/mix", true),
            share("/ro", true),
        ];
        let hidden = ["/ro", "/rw", "/mix"].map(|home| format!("{home}/.hidecore"));
        let hidden = [&hidden[..], &["/rw/link".to_owned()]].concat();
        let said = table.add_shares(&host, &shares, &hidden).unwrap();
        assert!(said.is_empty(), "{said:?}");
        // For the script, whatever order they are in.
        let place = |target: &str| {
            let gift = table.gifts.iter().find(|gift| gift.target == target);
            gift.unwrap().place.clone()
        };
        assert_eq!(table.gifts.len(), 4);
        let given = folder.join("by-number");
        for (number, target) in ["/net", "/mix", "/ro", "/rw"].into_iter().enumerate() {
            fs::create_dir_all(&given).unwrap();
            std::os::unix::fs::symlink(place(target), given.join(number.to_string())).unwrap();
        }
        let status = Command::new("unshare")
            .args(["--user", "--map-root-user", "--mount", "sh", "-c", SCRIPT])
            .arg("attack")
            .arg(&given)
            .arg(folder.join("machine"))
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn a_link_leads_only_to_the_hosts_folders() {
        let folder = tempfile::tempdir().unwrap();
        let host = host(folder.path());
        assert!(Found::find(&host, "/rw/out").unwrap().is_none());
        assert!(Found::find(&host, "/rw/file").unwrap().is_none());
        let find = |path| Found::find(&host, path).unwrap().unwrap();
        let (home, data) = (find("/rw"), find("/rw/link"));
        assert_eq!(data.way_from(&home), Some(Path::new("above/data")));
        assert_eq!(home.way_from(&data), None);
        assert!(find("/rw/above/data").is_in_or_is(&data));
        assert!(!find("/rw/above").is_in_or_is(&data));
        assert!(find("/rw/../../rw").is_in_or_is(&home));
    }

    #[test]
    fn hidecores_own_folder_is_given_to_nobody() {
        let folder = tempfile::tempdir().unwrap();
        let host = host(folder.path());
        fs::create_dir(host.join("rw/.hidecore/ssh")).unwrap();
        std::os::unix::fs::symlink(".hidecore", host.join("rw/way")).unwrap();
        let mut table = Table::new(folder.path().join("given")).unwrap();
        let shares = ["/rw/.hidecore", "/rw/.hidecore/ssh", "/rw/way/ssh", "/none"];
        let shares = shares.map(|path| share(path, false));
        let hidden = ["/rw/.hidecore".to_owned()];
        // Nothing is left to be mounted, which only root could.
        let said = table.add_shares(&host, &shares, &hidden).unwrap();
        assert_eq!(table.gifts, []);
        assert_eq!(said.len(), 4);
        assert!(
            said[..3]
                .iter()
                .all(|said| said.contains("no machine sees"))
        );
        assert!(said[3].contains("not shared"));
    }
}
