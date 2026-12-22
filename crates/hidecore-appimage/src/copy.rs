//! `~/.hidecore/app`: the folder out of an AppImage, and which file that was.

use std::ffi::OsStr;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use rustix::fs::{CWD, RenameFlags, renameat_with};
use rustix::io::Errno;

use crate::image::Image;

/// Where hideCore is in the image.
const INSIDE: &str = "usr/lib/hidecore";
/// Says of which image the copy is, by a line of what the file is like, and where
/// that was.
const FROM: &str = ".image";

/// The AppImage that the copy `app` came from.
pub fn image_of(app: &Path) -> Option<PathBuf> {
    let from = fs::read(app.join(FROM)).ok()?;
    let end = from.iter().position(|byte| *byte == b'\n')?;
    let path = PathBuf::from(OsStr::from_bytes(&from[end + 1..]));
    path.is_absolute().then_some(path)
}

/// Copies hideCore out of the image `file` to `app`, unless that is of the same
/// one. What runs from there runs on from the files it has open.
pub fn install(file: &Path, app: &Path) -> io::Result<()> {
    let about = file.metadata()?;
    let changed = about.modified()?.duration_since(UNIX_EPOCH);
    let changed = changed.map_or(0, |since| since.as_nanos());
    let version = env!("CARGO_PKG_VERSION");
    let mut from = format!("{version} {} {changed}\n", about.len()).into_bytes();
    let line = from.len();
    from.extend_from_slice(file.as_os_str().as_bytes());
    if let Ok(have) = fs::read(app.join(FROM))
        && have.starts_with(&from[..line])
    {
        // The same file, which may have moved.
        return if have == from {
            Ok(())
        } else {
            fs::write(app.join(FROM), from)
        };
    }
    let folder = app.parent().expect("in the data folder");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    let new = folder.join("app.new");
    remove(&new)?;
    Image::open(file)?.unpack(INSIDE, &new)?;
    fs::write(new.join(FROM), from)?;
    put(&new, app)
}

/// Gives `new` the name `app`, in one step: there is never a moment without a
/// whole one. The old one goes.
fn put(new: &Path, app: &Path) -> io::Result<()> {
    match renameat_with(CWD, new, CWD, app, RenameFlags::EXCHANGE) {
        Ok(()) => remove(new),
        Err(Errno::NOENT) => fs::rename(new, app),
        // A disk that has no such step.
        Err(Errno::INVAL | Errno::NOTSUP | Errno::NOSYS) => {
            remove(app)?;
            fs::rename(new, app)
        }
        Err(error) => Err(error.into()),
    }
}

fn remove(folder: &Path) -> io::Result<()> {
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::testing::appimage;

    #[test]
    fn a_copy_follows_its_image() {
        let folder = tempfile::tempdir().unwrap();
        let app = folder.path().join("data/app");
        let first = appimage(folder.path(), "first", "1.0.0");
        install(&first, &app).unwrap();
        assert_eq!(fs::read(app.join("name")).unwrap(), b"first");
        assert_eq!(image_of(&app), Some(first.clone()));

        // Not copied again, moved or not.
        fs::write(app.join("name"), "kept").unwrap();
        install(&first, &app).unwrap();
        let moved = folder.path().join("with a\nline.AppImage");
        fs::rename(&first, &moved).unwrap();
        install(&moved, &app).unwrap();
        assert_eq!(fs::read(app.join("name")).unwrap(), b"kept");
        assert_eq!(image_of(&app), Some(moved));

        let second = appimage(folder.path(), "second one", "2.0.0");
        install(&second, &app).unwrap();
        assert_eq!(fs::read(app.join("name")).unwrap(), b"second one");
        let left: Vec<_> = fs::read_dir(app.parent().unwrap()).unwrap().collect();
        assert_eq!(left.len(), 1);
    }

    #[test]
    fn a_folder_that_is_no_copy_has_no_image() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(image_of(folder.path()), None);
        fs::write(folder.path().join(FROM), "1 2 3\n").unwrap();
        assert_eq!(image_of(folder.path()), None);
    }
}
