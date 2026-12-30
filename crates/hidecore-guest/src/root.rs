//! The files of a system that may be hostile: every path is looked up inside
//! its root, wherever its links point (ADR 0023).

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;

use rustix::fs::{
    AtFlags, Gid, Mode, OFlags, ResolveFlags, Uid, chownat, fchmod, fchown, mkdirat, openat2,
    symlinkat, unlinkat,
};

/// The most that is read of a file whose size a machine decides.
const MOST: u64 = 1 << 20;

pub struct Root {
    folder: OwnedFd,
    /// Whose is what is made in it, if not the caller's.
    owner: Option<u32>,
}

impl Root {
    /// One that is open already.
    pub fn of(folder: OwnedFd) -> Self {
        Self {
            folder,
            owner: None,
        }
    }

    pub fn at(path: &Path) -> io::Result<Self> {
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
        Ok(Self {
            folder: rustix::fs::open(path, flags, Mode::empty())?,
            owner: None,
        })
    }

    /// Has whatever it makes from now on belong to `owner`. What is there keeps its
    /// own.
    pub fn owned_by(self, owner: u32) -> Self {
        Self {
            owner: Some(owner),
            ..self
        }
    }

    fn give_new(&self, folder: &OwnedFd, name: &str) -> io::Result<()> {
        if let Some(owner) = self.owner {
            let (user, group) = (Uid::from_raw(owner), Gid::from_raw(owner));
            let flags = AtFlags::SYMLINK_NOFOLLOW;
            chownat(folder, name, Some(user), Some(group), flags)?;
        }
        Ok(())
    }

    /// Opens a path as a program inside would.
    pub fn open(&self, path: &str, flags: OFlags, mode: Mode) -> io::Result<OwnedFd> {
        let path = path.trim_start_matches('/');
        let path = if path.is_empty() { "." } else { path };
        let resolve = ResolveFlags::IN_ROOT | ResolveFlags::NO_MAGICLINKS;
        Ok(openat2(
            &self.folder,
            path,
            flags | OFlags::CLOEXEC,
            mode,
            resolve,
        )?)
    }

    pub fn is_folder(&self, path: &str) -> bool {
        let flags = OFlags::PATH | OFlags::DIRECTORY;
        self.open(path, flags, Mode::empty()).is_ok()
    }

    pub fn has(&self, path: &str) -> bool {
        self.open(path, OFlags::PATH, Mode::empty()).is_ok()
    }

    /// The folder at `path`, made with those above it where they are missing.
    pub fn folder(&self, path: &str) -> io::Result<OwnedFd> {
        let flags = OFlags::PATH | OFlags::DIRECTORY;
        let mut so_far = String::new();
        let mut folder = self.open("", flags, Mode::empty())?;
        for part in path.split('/').filter(|part| !part.is_empty()) {
            so_far.push('/');
            so_far.push_str(part);
            folder = match self.open(&so_far, flags, Mode::empty()) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    mkdirat(&folder, part, Mode::from_raw_mode(0o755))?;
                    self.give_new(&folder, part)?;
                    self.open(&so_far, flags, Mode::empty())?
                }
                found => found?,
            };
        }
        Ok(folder)
    }

    pub fn read(&self, path: &str) -> io::Result<String> {
        // One that is a pipe must not hold us up.
        let flags = OFlags::RDONLY | OFlags::NONBLOCK;
        let file = File::from(self.open(path, flags, Mode::empty())?);
        let mut text = String::new();
        file.take(MOST).read_to_string(&mut text)?;
        Ok(text)
    }

    /// Writes a whole file. One that is there keeps its owner and mode.
    pub fn write(&self, path: &str, text: &str, mode: u32) -> io::Result<()> {
        let (folder, _) = split(path);
        self.folder(folder)?;
        let mode = Mode::from_raw_mode(mode);
        // Also behind a link, which is followed inside.
        let there = self.open(path, OFlags::WRONLY | OFlags::TRUNC, Mode::empty());
        let file = match there {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let file = self.open(path, OFlags::WRONLY | OFlags::CREATE, mode)?;
                if let Some(owner) = self.owner {
                    let (user, group) = (Uid::from_raw(owner), Gid::from_raw(owner));
                    fchown(&file, Some(user), Some(group))?;
                }
                file
            }
            file => file?,
        };
        File::from(file).write_all(text.as_bytes())
    }

    /// Puts a link at `path`, in the place of what was there.
    pub fn link(&self, target: &str, path: &str) -> io::Result<()> {
        let (folder, name) = split(path);
        let folder = self.folder(folder)?;
        match unlinkat(&folder, name, AtFlags::empty()) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }
        symlinkat(target, &folder, name)?;
        self.give_new(&folder, name)
    }

    pub fn remove(&self, path: &str) -> io::Result<()> {
        let (folder, name) = split(path);
        let flags = OFlags::PATH | OFlags::DIRECTORY;
        let Ok(folder) = self.open(folder, flags, Mode::empty()) else {
            return Ok(());
        };
        match unlinkat(&folder, name, AtFlags::empty()) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn give(&self, path: &str, id: u32, mode: u32) -> io::Result<()> {
        let file = self.open(path, OFlags::RDONLY, Mode::empty())?;
        fchown(&file, Some(Uid::from_raw(id)), Some(Gid::from_raw(id)))?;
        Ok(fchmod(&file, Mode::from_raw_mode(mode))?)
    }
}

impl AsFd for Root {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.folder.as_fd()
    }
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn no_link_leads_outside() {
        let place = tempfile::tempdir().unwrap();
        let inside = place.path().join("root");
        std::fs::create_dir_all(inside.join("etc")).unwrap();
        std::fs::create_dir(place.path().join("etc")).unwrap();
        std::fs::write(place.path().join("etc/passwd"), "the VM's").unwrap();
        symlink("../../etc/passwd", inside.join("etc/passwd")).unwrap();
        symlink(place.path(), inside.join("up")).unwrap();
        let root = Root::at(&inside).unwrap();
        assert!(root.read("/etc/passwd").is_err());
        assert!(root.write("up/etc/passwd", "ours", 0o644).is_err());
        assert!(!root.is_folder("up"));
        let kept = std::fs::read_to_string(place.path().join("etc/passwd")).unwrap();
        assert_eq!(kept, "the VM's");

        root.write("/etc/new/file", "text", 0o600).unwrap();
        assert_eq!(root.read("etc/new/file").unwrap(), "text");
        root.link("/dev/null", "etc/new/file").unwrap();
        assert!(inside.join("etc/new/file").is_symlink());
        root.remove("etc/new/file").unwrap();
        root.remove("etc/new/file").unwrap();
    }

    #[test]
    fn what_it_makes_has_the_owner_also_behind_a_link() {
        use std::os::unix::fs::{MetadataExt, chown};

        let place = tempfile::tempdir().unwrap();
        if !crate::owners::can_give(place.path()) {
            eprintln!("skipped: only root gives files away");
            return;
        }
        let owner = |name: &str| place.path().join(name).metadata().unwrap().uid();
        let root = Root::at(place.path()).unwrap().owned_by(70_000);
        root.write("etc/plain", "text", 0o644).unwrap();
        symlink("/run/made", place.path().join("etc/link")).unwrap();
        std::fs::create_dir(place.path().join("run")).unwrap();
        root.write("etc/link", "text", 0o644).unwrap();
        assert_eq!([owner("etc/plain"), owner("run/made")], [70_000; 2]);
        // One that is there keeps its own.
        chown(place.path().join("run/made"), Some(70_001), None).unwrap();
        root.write("etc/link", "new", 0o644).unwrap();
        assert_eq!(owner("run/made"), 70_001);
        assert_eq!(root.read("run/made").unwrap(), "new");
    }
}
