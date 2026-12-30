//! Deletes folders that hold what programs that are not trusted made: folders may be nested in
//! them without end, deeper than recursion or `std::fs::remove_dir_all` can go.

use std::ffi::CString;
use std::io;
use std::path::Path;

use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, RenameFlags, openat, renameat_with, unlinkat,
};
use rustix::io::Errno;

/// How many folders are open at once, one inside the other.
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
    empty(Dir::new(folder)?)?;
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
    /// Whether this pass through it came upon anything.
    found: bool,
}

/// Deletes all that is in the folder `top`. What is too deep to be opened from where it is
/// goes up into `top` first. Whatever vanishes meanwhile is as good as deleted.
fn empty(top: Dir) -> io::Result<()> {
    let mut levels = vec![Level {
        name: CString::default(),
        folder: top,
        found: false,
    }];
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
        if above.len() + 1 < DEEPEST {
            let inner = match openat(folder, name, FOLDER, Mode::empty()) {
                Err(Errno::NOENT) => continue,
                // A link now, perhaps: it is not followed.
                Err(Errno::NOTDIR | Errno::LOOP) => {
                    match unlinkat(folder, name, AtFlags::empty()) {
                        Ok(()) | Err(Errno::NOENT | Errno::ISDIR) => continue,
                        Err(error) => return Err(error.into()),
                    }
                }
                inner => inner?,
            };
            levels.push(Level {
                name: name.to_owned(),
                folder: Dir::new(inner)?,
                found: false,
            });
        } else {
            let top = above[0].folder.fd()?;
            loop {
                let free = format!(".hidecore-remove-{number}");
                number += 1;
                match renameat_with(folder, name, top, &free, RenameFlags::NOREPLACE) {
                    Err(Errno::EXIST) => {}
                    Ok(()) | Err(Errno::NOENT) => break,
                    Err(error) => return Err(error.into()),
                }
            }
            above[0].found = true;
        }
    }
    Ok(())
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
}
