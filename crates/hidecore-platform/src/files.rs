//! What systems say of files each in its own way: who may open one, and what one is
//! like. The only place that knows of modes and of Windows' attributes.
//!
//! On Windows what is made in a folder has that folder's rights, and in the user's own
//! only they, the system and its administrators have any. hideCore's folder is there, so
//! nothing is asked for it besides. A private file and what [`only_users`] gets are the
//! user's alone wherever they are.

use std::fs::{self, DirBuilder, File};
use std::io::{self, Write};
use std::path::Path;

fn private() -> DirBuilder {
    #[allow(unused_mut)]
    let mut folder = DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder
}

/// Makes a new folder that only the user enters. Fails if something is there.
pub fn new_private_folder(path: &Path) -> io::Result<()> {
    private().create(path)
}

/// Makes a folder that only the user enters, and those above it that are missing. One
/// that is there stays as it is.
pub fn make_private_folder(path: &Path) -> io::Result<()> {
    private().recursive(true).create(path)
}

/// As [`make_private_folder`], and one that is there becomes so.
pub fn private_folder(path: &Path) -> io::Result<()> {
    make_private_folder(path)?;
    set_mode(path, 0o700)
}

/// Makes a new file, to write to, that only the user opens.
pub fn new_private_file(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        let mut options = fs::OpenOptions::new();
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.write(true).create_new(true).open(path)
    }
    #[cfg(windows)]
    crate::windows::new_file(path)
}

/// Puts `whole` in the place of the file, as one that only the user opens. Either the old
/// file or the new one is there, whenever it ends. It is written beside first, as the
/// file's name with the ending `new`: two who write the same one take turns.
pub fn write_private(file: &Path, whole: &[u8]) -> io::Result<()> {
    let beside = file.with_extension("new");
    // One that was left over when it ended in between.
    match fs::remove_file(&beside) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut new = new_private_file(&beside)?;
    new.write_all(whole)?;
    new.sync_all()?;
    // Windows neither renames nor removes a file that is open.
    drop(new);
    replace(&beside, file)
}

/// Makes a file or a folder that is there one that only the user opens, if it is not so.
/// Says whether that had to be done.
pub fn only_users(path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = fs::metadata(path)?;
        if metadata.permissions().mode() & 0o077 == 0 {
            return Ok(false);
        }
        let mode = if metadata.is_dir() { 0o700 } else { 0o600 };
        set_mode(path, mode).map(|()| true)
    }
    #[cfg(windows)]
    crate::windows::only_users(path)
}

/// Whether the drive that `path` is on keeps who may open a file.
pub fn keeps_rights(path: &Path) -> io::Result<bool> {
    #[cfg(windows)]
    return crate::windows::keeps_rights(path);
    #[cfg(not(windows))]
    fs::metadata(path).map(|_| true)
}

/// The drive that a file is on, and its number there, which has 128 bits on ReFS.
pub type Identity = (u64, [u64; 2]);

/// Which file an open one is, whatever its name. Two that are there at one time never have
/// the same.
pub fn identity(file: &File) -> io::Result<Identity> {
    #[cfg(windows)]
    return crate::windows::identity(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        file.metadata().map(|file| (file.dev(), [0, file.ino()]))
    }
}

/// Whether a file can take the place of what is at `path`, for before the work of making
/// it. On Windows it cannot while another program has that one open, nor if it is
/// read-only.
pub fn can_replace(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        /// The right to delete it, or to put another in its place: `DELETE`.
        const DELETE: u32 = 0x0001_0000;
        match fs::OpenOptions::new().access_mode(DELETE).open(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(in_words(error, path)),
            Ok(_) => {}
        }
        if fs::metadata(path).is_ok_and(|file| file.permissions().readonly()) {
            return Err(io::Error::other(format!("{} is read-only", path.display())));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(())
    }
}

/// Puts the file `from` in the place of `to`.
pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    let Err(error) = fs::rename(from, to) else {
        return Ok(());
    };
    // Windows only says that access is denied, whatever the reason is.
    if error.kind() == io::ErrorKind::PermissionDenied {
        can_replace(to)?;
    }
    Err(in_words(error, to))
}

fn in_words(error: io::Error, path: &Path) -> io::Error {
    /// Another program has it open: `ERROR_SHARING_VIOLATION`.
    const IN_USE: i32 = 32;
    if cfg!(windows) && error.raw_os_error() == Some(IN_USE) {
        let why = format!("{} is open in another program", path.display());
        return io::Error::other(why);
    }
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

/// Gives a file or folder this mode, where there are modes.
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    return fs::set_permissions(
        path,
        <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(mode),
    );
    #[cfg(windows)]
    {
        let _ = mode;
        fs::metadata(path).map(drop)
    }
}

/// What a file is like: what an edit, a `chmod`, a `touch`, a removal or a rename
/// changes. Not the time of its last change of any kind, which hideCore's own guest
/// moves (ADR 0015).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    /// In the system's own units.
    pub modified: (i64, i64),
    pub size: u64,
    /// Which file it is. Where that is not said, when it was made.
    pub identity: u64,
    /// Its mode or its attributes.
    pub kind: u32,
}

impl Stamp {
    /// `None` if nothing is there. Of a link, not of what it leads to.
    pub fn of(path: &Path) -> Option<Self> {
        let metadata = fs::symlink_metadata(path).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Some(Self {
                modified: (metadata.mtime(), metadata.mtime_nsec()),
                size: metadata.size(),
                identity: metadata.ino(),
                kind: metadata.mode(),
            })
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            Some(Self {
                modified: (metadata.last_write_time().cast_signed(), 0),
                size: metadata.file_size(),
                identity: metadata.creation_time(),
                kind: metadata.file_attributes(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::*;

    #[test]
    fn a_file_takes_the_place_of_another() {
        let folder = tempfile::tempdir().unwrap();
        let [from, to] = ["from", "to"].map(|name| folder.path().join(name));
        fs::write(&from, "new").unwrap();
        can_replace(&to).unwrap();
        fs::write(&to, "old").unwrap();
        can_replace(&to).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // As most programs open a file: nobody may delete it meanwhile.
            let open = fs::OpenOptions::new().read(true).share_mode(1).open(&to);
            for refused in [can_replace(&to), replace(&from, &to)] {
                let why = refused.unwrap_err().to_string();
                assert!(why.ends_with("is open in another program"), "{why}");
            }
            drop(open);
            let read_only = |is: bool| {
                let mut permissions = fs::metadata(&to).unwrap().permissions();
                permissions.set_readonly(is);
                fs::set_permissions(&to, permissions).unwrap();
            };
            read_only(true);
            for refused in [can_replace(&to), replace(&from, &to)] {
                let why = refused.unwrap_err().to_string();
                assert!(why.ends_with("is read-only"), "{why}");
            }
            read_only(false);
            assert_eq!(fs::read(&to).unwrap(), b"old");
        }
        replace(&from, &to).unwrap();
        assert_eq!(fs::read(&to).unwrap(), b"new");
        assert!(replace(&from, &to).is_err(), "it is gone");
    }

    #[test]
    fn a_private_file_is_written_whole_over_another() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.json");
        // What was left over does not stand in the way.
        fs::write(folder.path().join("a.new"), "half").unwrap();
        for text in ["first", "second"] {
            write_private(&path, text.as_bytes()).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn a_stamp_moves_with_what_is_done_to_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a");
        assert_eq!(Stamp::of(&path), None);
        let mut file = new_private_file(&path).unwrap();
        // Not over one that is there.
        assert!(new_private_file(&path).is_err());
        let first = Stamp::of(&path).unwrap();
        assert_eq!(Stamp::of(&path), Some(first));
        file.write_all(b"text").unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000))
            .unwrap();
        drop(file);
        let written = Stamp::of(&path).unwrap();
        assert!(written.size == 4 && written.modified != first.modified);
        let mut read_only = fs::metadata(&path).unwrap().permissions();
        read_only.set_readonly(true);
        fs::set_permissions(&path, read_only).unwrap();
        assert_ne!(Stamp::of(&path).unwrap().kind, written.kind);
    }

    #[test]
    fn a_file_is_itself_under_every_name() {
        let folder = tempfile::tempdir().unwrap();
        let [one, two] = ["one", "two"].map(|name| folder.path().join(name));
        let of = |path: &Path| identity(&File::open(path).unwrap()).unwrap();
        fs::write(&one, "").unwrap();
        let first = of(&one);
        fs::rename(&one, &two).unwrap();
        assert_eq!(of(&two), first);
        // Windows gives this one the time that the first was made.
        fs::write(&one, "").unwrap();
        assert_ne!(of(&one), first);
        assert!(keeps_rights(folder.path()).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn what_is_private_is_so() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let folder = home.path().join("one").join("two");
        private_folder(&folder).unwrap();
        assert_eq!(mode(&folder), 0o700);
        assert_eq!(mode(folder.parent().unwrap()), 0o700);
        set_mode(&folder, 0o755).unwrap();
        make_private_folder(&folder).unwrap();
        assert_eq!(mode(&folder), 0o755);
        private_folder(&folder).unwrap();
        assert_eq!(mode(&folder), 0o700);
        assert!(new_private_folder(&folder).is_err());
        new_private_folder(&folder.join("three")).unwrap();
        assert_eq!(mode(&folder.join("three")), 0o700);
        let file = folder.join("file");
        new_private_file(&file).unwrap();
        assert_eq!(mode(&file), 0o600);
        assert!(!only_users(&file).unwrap());
        for (path, open, private) in [(&file, 0o644, 0o600), (&folder, 0o755, 0o700)] {
            set_mode(path, open).unwrap();
            assert!(only_users(path).unwrap());
            assert_eq!(mode(path), private);
        }
    }
}
