//! Reads the files below one folder, for the app (ADR 0020). The kernel keeps
//! every path inside, whatever symlinks say.

use std::ffi::{CStr, OsStr, OsString};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};

use hidecore_core::files::{
    Entry, FileFrame, FileKind, FilePath, FileReply, FileRequest, Link, Name, PIECE, read_frame,
    write_data, write_message,
};
use rustix::fs::{
    AtFlags, Dir, FileType, Mode, OFlags, ResolveFlags, Stat, fstat, openat, openat2, readlinkat,
    statat,
};

/// How many entries of a folder go in one message.
const ENTRIES: usize = 500;

/// Folders in folders, in a copy: each takes a file descriptor.
const DEEPEST: usize = 256;

/// A folder to read below.
pub struct Tree {
    root: OwnedFd,
    links: ResolveFlags,
    /// What is said of a path that leaves it.
    outside: &'static str,
}

impl Tree {
    /// Where a symlink that leads out of the folder leads nowhere.
    pub fn closed(root: OwnedFd) -> Self {
        Self {
            root,
            links: ResolveFlags::BENEATH,
            outside: "it leads outside",
        }
    }

    /// Where the folder is all there is, as `/` is in a container.
    pub fn whole(root: OwnedFd) -> Self {
        Self {
            root,
            links: ResolveFlags::IN_ROOT,
            // Nothing else leads out of it.
            outside: "a volume, a folder or a part of the system is mounted there",
        }
    }

    fn open(&self, path: &OsStr, flags: OFlags) -> io::Result<OwnedFd> {
        let inside = self.links | ResolveFlags::NO_MAGICLINKS | ResolveFlags::NO_XDEV;
        let flags = flags | OFlags::CLOEXEC;
        openat2(&self.root, path, flags, Mode::empty(), inside).map_err(|error| match error {
            rustix::io::Errno::XDEV => io::Error::other(self.outside),
            error => error.into(),
        })
    }
}

/// `path` for the kernel, from the root.
fn joined(path: &[Name]) -> io::Result<OsString> {
    let mut bytes = b".".to_vec();
    for name in path {
        if !name.is_plain() {
            return Err(io::Error::other(format!(
                "{name:?} is not the name of a file"
            )));
        }
        bytes.push(b'/');
        bytes.extend_from_slice(name.bytes());
    }
    Ok(OsString::from_vec(bytes))
}

fn kind(stat: &Stat) -> FileKind {
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::Directory => FileKind::Folder,
        FileType::RegularFile => FileKind::File,
        FileType::Symlink => FileKind::Link,
        _ => FileKind::Other,
    }
}

fn entry(name: Name, stat: &Stat) -> Entry {
    let kind = kind(stat);
    Entry {
        name,
        kind,
        size: match kind {
            FileKind::File => u64::try_from(stat.st_size).unwrap_or(0),
            _ => 0,
        },
        mode: stat.st_mode & 0o7777,
        uid: stat.st_uid,
        gid: stat.st_gid,
        modified: stat.st_mtime,
        link: None,
    }
}

/// Opens a file to read it, and nothing that is not one: opening a FIFO
/// waits for somebody to write, and a device does what it does. So first the
/// file is only named, looked at, and then opened as what it was.
fn readable(named: &OwnedFd) -> io::Result<Option<File>> {
    if kind(&fstat(named)?) != FileKind::File {
        return Ok(None);
    }
    File::open(format!("/proc/self/fd/{}", named.as_raw_fd())).map(Some)
}

/// Answers requests until the other end leaves.
pub fn serve(tree: &Tree, stream: &(impl AsFd + ?Sized)) -> io::Result<()> {
    let stream = File::from(stream.as_fd().try_clone_to_owned()?);
    let mut requests = BufReader::new(&stream);
    let mut out = BufWriter::with_capacity(2 * PIECE, &stream);
    write_message(&mut out, &FileReply::Opened)?;
    out.flush()?;
    while let Some(frame) = read_frame::<FileRequest>(&mut requests)? {
        let FileFrame::Message(request) = frame else {
            return Err(io::Error::other("bytes that nobody asked for"));
        };
        let answered = match &request {
            FileRequest::List { path } => list(tree, path, &mut out),
            FileRequest::Read { path, limit } => read(tree, path, *limit, &mut out),
            FileRequest::Copy { path } => copy(tree, path, &mut out),
        };
        let last = match answered {
            Ok(()) => FileReply::Done,
            // If the other end is what failed, so does this.
            Err(error) => FileReply::Error {
                message: said(&error),
            },
        };
        write_message(&mut out, &last)?;
        out.flush()?;
    }
    Ok(())
}

/// Without the number at the end, `(os error 2)`.
fn said(error: &io::Error) -> String {
    let text = error.to_string();
    match text.rfind(" (os error ") {
        Some(end) => text[..end].to_owned(),
        None => text,
    }
}

fn list(tree: &Tree, path: &[Name], out: &mut impl Write) -> io::Result<()> {
    let place = joined(path)?;
    let folder = tree.open(&place, OFlags::RDONLY | OFlags::DIRECTORY)?;
    let mut entries = Vec::new();
    for found in Dir::read_from(&folder)? {
        let found = found?;
        let name = found.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        // Gone since the folder was read, as in a volume in use.
        let Ok(stat) = statat(&folder, name, AtFlags::SYMLINK_NOFOLLOW) else {
            continue;
        };
        let mut entry = entry(Name::new(name.to_bytes()), &stat);
        if entry.kind == FileKind::Link {
            entry.link = link(tree, &folder, &place, name);
        }
        entries.push(entry);
        if entries.len() == ENTRIES {
            let entries = std::mem::take(&mut entries);
            write_message(out, &FileReply::Entries { entries })?;
        }
    }
    write_message(out, &FileReply::Entries { entries })
}

/// Where the symlink `name` in `folder`, which is at `place`, points to.
fn link(tree: &Tree, folder: &OwnedFd, place: &OsStr, name: &CStr) -> Option<Link> {
    let to = readlinkat(folder, name, Vec::new()).ok()?;
    let mut path = place.to_owned();
    path.push("/");
    path.push(OsStr::from_bytes(name.to_bytes()));
    let target = tree
        .open(&path, OFlags::PATH)
        .and_then(|target| Ok(fstat(target)?));
    Some(Link {
        to: Name::new(to.to_bytes()),
        leads_to: target.ok().map(|stat| kind(&stat)),
    })
}

fn last(path: &[Name]) -> Name {
    path.last().cloned().unwrap_or(Name::Text(String::new()))
}

fn read(tree: &Tree, path: &[Name], limit: u64, out: &mut impl Write) -> io::Result<()> {
    let named = tree.open(&joined(path)?, OFlags::PATH)?;
    let Some(file) = readable(&named)? else {
        return Err(io::Error::other("it is not a file"));
    };
    let entry = entry(last(path), &fstat(&file)?);
    let path = FilePath::new();
    write_message(out, &FileReply::Item { path, entry })?;
    pour(file, limit, out)
}

/// Sends the first `limit` bytes of a file. One that grows ends there, and one
/// that shrinks ends sooner.
fn pour(file: File, limit: u64, out: &mut impl Write) -> io::Result<()> {
    let mut file = file.take(limit);
    let mut piece = vec![0; PIECE];
    loop {
        match file.read(&mut piece) {
            Ok(0) => return Ok(()),
            Ok(read) => write_data(out, &piece[..read])?,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

fn copy(tree: &Tree, path: &[Name], out: &mut impl Write) -> io::Result<()> {
    let named = tree.open(&joined(path)?, OFlags::PATH)?;
    let stat = fstat(&named)?;
    let entry = entry(last(path), &stat);
    match entry.kind {
        FileKind::File | FileKind::Folder => {}
        _ => return Err(io::Error::other("it is not a file or a folder")),
    }
    copy_item(&named, entry, &mut FilePath::new(), out)
}

/// Sends a file, or a folder and what is in it, already opened by name.
fn copy_item(
    named: &OwnedFd,
    entry: Entry,
    path: &mut FilePath,
    out: &mut impl Write,
) -> io::Result<()> {
    let left_out = |out: &mut _, path: &FilePath, why: String| {
        let path = path.clone();
        write_message(out, &FileReply::LeftOut { path, why })
    };
    if entry.kind == FileKind::File {
        // Opened first: what cannot be is left out, and not a file cut short.
        return match readable(named) {
            Ok(Some(file)) => {
                let size = entry.size;
                let path = path.clone();
                write_message(out, &FileReply::Item { path, entry })?;
                pour(file, size, out)
            }
            Ok(None) => left_out(out, path, "it is not a file any more".into()),
            Err(error) => left_out(out, path, said(&error)),
        };
    }
    if path.len() >= DEEPEST {
        return left_out(out, path, "it is too deep".into());
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let folder = match openat(named, ".", flags, Mode::empty()) {
        Ok(folder) => folder,
        Err(error) => return left_out(out, path, said(&error.into())),
    };
    let item = FileReply::Item {
        path: path.clone(),
        entry,
    };
    write_message(out, &item)?;
    for found in Dir::read_from(&folder)? {
        let found = found?;
        let name = found.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        path.push(Name::new(name.to_bytes()));
        copy_child(&folder, name, path, out)?;
        path.pop();
    }
    Ok(())
}

/// Sends what `name` is in `folder`: a symlink as one, and never what it
/// points to.
fn copy_child(
    folder: &OwnedFd,
    name: &CStr,
    path: &mut FilePath,
    out: &mut impl Write,
) -> io::Result<()> {
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    // Gone since the folder was read.
    let Ok(named) = openat(folder, name, flags, Mode::empty()) else {
        return Ok(());
    };
    let mut entry = entry(last(path), &fstat(&named)?);
    match entry.kind {
        FileKind::File | FileKind::Folder => copy_item(&named, entry, path, out),
        FileKind::Link => {
            let to = readlinkat(&named, c"", Vec::new())?;
            entry.link = Some(Link {
                to: Name::new(to.to_bytes()),
                leads_to: None,
            });
            let path = path.clone();
            write_message(out, &FileReply::Item { path, entry })
        }
        FileKind::Other => {
            let why = "it is a FIFO, a socket or a device".to_owned();
            let path = path.clone();
            write_message(out, &FileReply::LeftOut { path, why })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixStream;
    use std::path::Path;

    use super::*;

    fn names(path: &str) -> FilePath {
        path.split('/')
            .filter(|name| !name.is_empty())
            .map(|name| Name::Text(name.to_owned()))
            .collect()
    }

    fn folder(path: &Path) -> OwnedFd {
        File::open(path).unwrap().into()
    }

    /// `secret` and, next to it, `volume`, full of ways out.
    fn volume() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("secret"), "hidden").unwrap();
        let volume = dir.path().join("volume");
        std::fs::create_dir_all(volume.join("app/logs")).unwrap();
        std::fs::write(volume.join("app/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(volume.join("app/logs/one"), vec![7; 3 * PIECE + 5]).unwrap();
        std::fs::write(volume.join(OsStr::from_bytes(b"caf\xe9")), "").unwrap();
        symlink("app/main.rs", volume.join("main")).unwrap();
        symlink("app", volume.join("current")).unwrap();
        symlink("../secret", volume.join("up")).unwrap();
        symlink("/etc/passwd", volume.join("absolute")).unwrap();
        symlink("/app/main.rs", volume.join("rooted")).unwrap();
        symlink("gone", volume.join("broken")).unwrap();
        let fifo = std::process::Command::new("mkfifo")
            .arg(volume.join("app/fifo"))
            .status();
        assert!(fifo.unwrap().success());
        dir
    }

    struct Asking {
        stream: UnixStream,
        input: BufReader<UnixStream>,
    }

    impl Asking {
        fn new(tree: Tree) -> Self {
            let (stream, theirs) = UnixStream::pair().unwrap();
            std::thread::spawn(move || serve(&tree, &theirs));
            let input = BufReader::new(stream.try_clone().unwrap());
            let mut asking = Self { stream, input };
            assert_eq!(asking.next(), FileFrame::Message(FileReply::Opened));
            asking
        }

        fn next(&mut self) -> FileFrame<FileReply> {
            read_frame(&mut self.input).unwrap().expect("more")
        }

        fn ask(&mut self, request: &FileRequest) -> Result<Vec<FileFrame<FileReply>>, String> {
            write_message(&mut self.stream, request).unwrap();
            let mut frames = Vec::new();
            loop {
                match self.next() {
                    FileFrame::Message(FileReply::Done) => return Ok(frames),
                    FileFrame::Message(FileReply::Error { message }) => return Err(message),
                    frame => frames.push(frame),
                }
            }
        }

        fn list(&mut self, path: &str) -> Result<Vec<Entry>, String> {
            let path = names(path);
            let mut all = Vec::new();
            for frame in self.ask(&FileRequest::List { path })? {
                match frame {
                    FileFrame::Message(FileReply::Entries { entries }) => all.extend(entries),
                    other => panic!("{other:?}"),
                }
            }
            all.sort_by(|one, other| one.name.cmp(&other.name));
            Ok(all)
        }

        fn read(&mut self, path: &str, limit: u64) -> Result<Vec<u8>, String> {
            let path = names(path);
            let mut bytes = Vec::new();
            for frame in self.ask(&FileRequest::Read { path, limit })? {
                if let FileFrame::Data(data) = frame {
                    bytes.extend(data);
                }
            }
            Ok(bytes)
        }
    }

    #[test]
    fn a_volume_keeps_what_is_outside_out() {
        let dir = volume();
        let mut volume = Asking::new(Tree::closed(folder(&dir.path().join("volume"))));
        let entries = volume.list("").unwrap();
        let leads = |name: &str| {
            let entry = entries.iter().find(|entry| entry.name.to_string() == name);
            entry.unwrap().link.as_ref().unwrap().leads_to
        };
        assert_eq!(entries.len(), 8);
        assert_eq!(leads("main"), Some(FileKind::File));
        assert_eq!(leads("current"), Some(FileKind::Folder));
        for out in ["up", "absolute", "rooted", "broken"] {
            assert_eq!(leads(out), None, "{out}");
            assert!(volume.read(out, 100).is_err(), "{out}");
        }
        assert_eq!(volume.read("up", 100).unwrap_err(), "it leads outside");
        assert_eq!(
            volume.read("current/main.rs", 100).unwrap(),
            b"fn main() {}\n"
        );
        assert_eq!(volume.list("current").unwrap().len(), 3);

        // Nothing but names, whoever asks.
        for name in ["..", ".", "", "../secret", "app/main.rs"] {
            let path = vec![Name::Text(name.to_owned())];
            let list = FileRequest::List { path: path.clone() };
            assert!(volume.ask(&list).is_err(), "{name:?}");
            assert!(volume.ask(&FileRequest::Copy { path }).is_err(), "{name:?}");
        }
        assert_eq!(
            volume.list("nothing").unwrap_err(),
            "No such file or directory"
        );
        // It would wait for ever.
        assert_eq!(volume.read("app/fifo", 1).unwrap_err(), "it is not a file");
        assert!(volume.read("app", 1).is_err());
    }

    #[test]
    fn an_image_is_all_there_is() {
        let dir = volume();
        let mut image = Asking::new(Tree::whole(folder(&dir.path().join("volume"))));
        assert_eq!(image.read("rooted", 100).unwrap(), b"fn main() {}\n");
        // There is none in this image: the host's is not it.
        assert!(image.read("absolute", 100).is_err());
        assert!(image.read("up", 100).is_err());
        assert_eq!(image.read("main", 2).unwrap(), b"fn");
    }

    #[test]
    fn a_copy_of_a_folder() {
        let dir = volume();
        let mut volume = Asking::new(Tree::closed(folder(&dir.path().join("volume"))));
        let path = names("");
        let frames = volume.ask(&FileRequest::Copy { path }).unwrap();
        let mut sizes = std::collections::BTreeMap::new();
        let (mut current, mut left_out) = (String::new(), Vec::new());
        for frame in frames {
            match frame {
                FileFrame::Message(FileReply::Item { path, entry }) => {
                    let path: Vec<_> = path.iter().map(Name::to_string).collect();
                    current = path.join("/");
                    let parent = path[..path.len().saturating_sub(1)].join("/");
                    assert!(path.is_empty() || sizes.contains_key(&parent), "{current}");
                    if entry.kind == FileKind::Link {
                        assert!(entry.link.is_some());
                    }
                    sizes.insert(current.clone(), 0);
                }
                FileFrame::Data(data) => *sizes.get_mut(&current).unwrap() += data.len(),
                FileFrame::Message(FileReply::LeftOut { path, .. }) => {
                    left_out.push(path.last().unwrap().to_string());
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(left_out, ["fifo"]);
        assert_eq!(sizes["app/logs/one"], 3 * PIECE + 5);
        assert_eq!(sizes["app/main.rs"], 13);
        assert_eq!(sizes["up"], 0, "a symlink, not what it points to");
        assert_eq!(sizes.len(), 12);
    }

    #[test]
    fn a_large_folder_comes_in_pieces() {
        let dir = tempfile::tempdir().unwrap();
        for number in 0..=ENTRIES {
            std::fs::write(dir.path().join(number.to_string()), "").unwrap();
        }
        let mut volume = Asking::new(Tree::closed(folder(dir.path())));
        assert_eq!(volume.list("").unwrap().len(), ENTRIES + 1);
    }
}
