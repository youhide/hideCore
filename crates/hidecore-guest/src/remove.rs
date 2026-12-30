//! Deletes folders that hold what programs that are not trusted made: folders may be nested in
//! them without end, deeper than recursion or `std::fs::remove_dir_all` can go.

use std::ffi::{CStr, CString};
use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::path::Path;

use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, RenameFlags, fstat, openat, renameat_with, unlinkat,
};
use rustix::io::Errno;

/// How many folders are open at once, one inside the other. More only where a folder cannot be
/// moved up, as at the edge of a Btrfs subvolume.
const DEEPEST: usize = 64;

const FOLDER: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// Like `std::fs::remove_dir_all`: deletes what is at `path` with all that is in it, and
/// follows no link.
pub fn remove_all(path: &Path) -> io::Result<()> {
    let folder = match openat(CWD, path, FOLDER, Mode::empty()) {
        Err(Errno::NOTDIR | Errno::LOOP) if path.symlink_metadata()?.is_symlink() => {
            return std::fs::remove_file(path);
        }
        folder => folder?,
    };
    empty(folder)?;
    match unlinkat(CWD, path, AtFlags::REMOVEDIR) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// A folder that is being emptied.
struct Level {
    /// In the folder above.
    name: CString,
    folder: Dir,
    /// The disk that what is in it is on. A Btrfs subvolume is one of its own.
    device: u64,
    /// Whether this pass through it came upon anything.
    found: bool,
}

impl Level {
    fn new(name: CString, folder: OwnedFd) -> io::Result<Self> {
        Ok(Self {
            name,
            device: fstat(&folder)?.st_dev,
            folder: Dir::new(folder)?,
            found: false,
        })
    }
}

/// Deletes all that is in the folder `top`. What is too deep to be opened from where it is
/// goes up first, into the highest folder on its disk. Whatever vanishes meanwhile is as good as
/// deleted.
fn empty(top: OwnedFd) -> io::Result<()> {
    let mut levels = vec![Level::new(CString::default(), top)?];
    let mut number = 0_u64;
    while let Some((level, above)) = levels.split_last_mut() {
        let entry = match level.folder.read() {
            None | Some(Err(Errno::NOENT)) => {
                // Once more, until there is nothing: entries may have come in.
                if std::mem::take(&mut level.found) {
                    level.folder.rewind();
                    continue;
                }
                let name = std::mem::take(&mut level.name);
                levels.pop();
                if let Some(above) = levels.last() {
                    match unlinkat(above.folder.fd()?, &name, AtFlags::REMOVEDIR) {
                        // A link or a file in its place goes with the next pass.
                        Ok(()) | Err(Errno::NOENT | Errno::NOTDIR) => {}
                        Err(error) => return Err(error.into()),
                    }
                }
                continue;
            }
            Some(entry) => entry?,
        };
        let name = entry.file_name();
        if name == c"." || name == c".." {
            continue;
        }
        level.found = true;
        let folder = level.folder.fd()?;
        if entry.file_type() != FileType::Directory {
            match unlinkat(folder, name, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => continue,
                // It is a folder after all.
                Err(Errno::ISDIR) => {}
                Err(error) => return Err(error.into()),
            }
        }
        if above.len() + 1 >= DEEPEST
            && let Some(into) = above.iter_mut().find(|into| into.device == level.device)
            && move_up(folder, name, into.folder.fd()?, &mut number)?
        {
            into.found = true;
            continue;
        }
        let inner = match openat(folder, name, FOLDER, Mode::empty()) {
            Err(Errno::NOENT) => continue,
            // A link now, perhaps: it is not followed.
            Err(Errno::NOTDIR | Errno::LOOP) => match unlinkat(folder, name, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT | Errno::ISDIR) => continue,
                Err(error) => return Err(error.into()),
            },
            inner => inner?,
        };
        let inner = Level::new(name.to_owned(), inner)?;
        levels.push(inner);
    }
    Ok(())
}

/// Moves the folder `name` of `from` into `into`, under a name that is free there. Says no where
/// the system will not have it moved, so that it is opened where it is. That a disk is full is no
/// reason to delete nothing. But what is busy has something mounted on it, and is not opened.
fn move_up(from: BorrowedFd, name: &CStr, into: BorrowedFd, number: &mut u64) -> io::Result<bool> {
    loop {
        let free = format!(".hidecore-remove-{number}");
        *number += 1;
        match renameat_with(from, name, into, &free, RenameFlags::NOREPLACE) {
            Err(Errno::EXIST) => {}
            Ok(()) | Err(Errno::NOENT) => return Ok(true),
            Err(
                Errno::XDEV
                | Errno::INVAL
                | Errno::NOSYS
                | Errno::NOSPC
                | Errno::DQUOT
                | Errno::MLINK
                | Errno::ACCESS
                | Errno::PERM,
            ) => return Ok(false),
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn links_nothing_and_empty_folders() {
        let place = tempfile::tempdir().unwrap();
        let outside = place.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("stays"), "").unwrap();
        let link = place.path().join("link");
        symlink(&outside, &link).unwrap();
        remove_all(&link).unwrap();
        assert!(link.symlink_metadata().is_err());
        assert!(outside.join("stays").exists());

        let error = remove_all(&link).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(remove_all(&outside.join("stays")).is_err());
        assert!(outside.join("stays").exists());

        let empty = place.path().join("empty");
        fs::create_dir(&empty).unwrap();
        remove_all(&empty).unwrap();
        assert!(!empty.exists());
    }

    #[test]
    fn names_it_would_move_folders_to_may_be_taken() {
        let place = tempfile::tempdir().unwrap();
        let top = place.path().join("top");
        let mut deep = top.clone();
        for _ in 0..3 * DEEPEST {
            deep.push("d");
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("file"), "").unwrap();
        fs::write(top.join(".hidecore-remove-0"), "").unwrap();
        fs::create_dir_all(top.join(".hidecore-remove-1/full")).unwrap();
        fs::create_dir(top.join(".hidecore-remove-2")).unwrap();
        symlink(place.path(), top.join(".hidecore-remove-3")).unwrap();
        fs::write(place.path().join("stays"), "").unwrap();
        remove_all(&top).unwrap();
        assert!(!top.exists());
        assert!(place.path().join("stays").exists());
    }

    /// Who is not root may delete an empty folder that is not theirs to write to, but not move it.
    #[test]
    fn a_folder_that_cannot_be_moved_is_emptied_where_it_is() {
        use std::os::unix::fs::PermissionsExt;

        let place = tempfile::tempdir().unwrap();
        let top = place.path().join("top");
        let mut deep = top.clone();
        // The next one is the first that would be moved.
        for _ in 0..DEEPEST - 1 {
            deep.push("d");
        }
        fs::create_dir_all(deep.join("empty")).unwrap();
        fs::set_permissions(deep.join("empty"), fs::Permissions::from_mode(0o500)).unwrap();
        remove_all(&top).unwrap();
        assert!(!top.exists());
    }

    /// Subvolumes inside each other, further down than folders stay open.
    #[test]
    #[ignore = "needs a Btrfs and its `btrfs` command: set TMPDIR to a folder on one"]
    fn subvolumes_far_down_go_too() {
        let place = tempfile::tempdir().unwrap();
        let top = place.path().join("top");
        fs::create_dir(&top).unwrap();
        let mut path = top.clone();
        // Also one right below another, and one where the first is moved up to.
        for folders in [DEEPEST + 6, 3, 0, 2 * DEEPEST, 1] {
            for _ in 0..folders {
                path.push("d");
            }
            fs::create_dir_all(&path).unwrap();
            path.push("subvolume");
            let made = std::process::Command::new("btrfs")
                .args(["subvolume", "create"])
                .arg(&path)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(made.success(), "no Btrfs");
            fs::create_dir_all(path.join("folder/below")).unwrap();
            fs::write(path.join("folder/file"), "").unwrap();
        }
        remove_all(&top).unwrap();
        assert!(!top.exists());
    }
}
