//! The files of a volume, an image, a container or a machine (ADR 0020), read by the guest's agent on
//! a connection that neither wakes the VM nor keeps it up, and copies of them
//! on this machine.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub use hidecore_core::files::{Entry, FileKind, FilePath, Link, Name, Place};
use hidecore_core::files::{FileFrame, FileReply, FileRequest, read_frame, write_message};
use hidecore_core::protocol::ClientMessage;
use hidecore_platform::files::{self, new_private_folder};
use hidecore_platform::ipc::BlockingStream as Socket;

use crate::control::Client;
use crate::docker::Stopper;

/// A volume, an image, a container or a machine that is open.
pub struct Files {
    socket: Socket,
    input: BufReader<Socket>,
}

impl Files {
    /// Without `wake` it must run, and this does not keep it up.
    pub fn open(control: &Path, place: &Place, wake: bool) -> io::Result<Self> {
        let mut client =
            Client::connect(control)?.ok_or_else(|| io::Error::other("hideCore is not running"))?;
        client.ask(&ClientMessage::Files {
            place: place.clone(),
            wake,
        })?;
        let socket = client.stream;
        let mut files = Self {
            input: BufReader::new(socket.try_clone()?),
            socket,
        };
        match files.next()? {
            FileFrame::Message(FileReply::Opened) => Ok(files),
            _ => Err(unexpected()),
        }
    }

    /// Ends the connection from another thread.
    pub(crate) fn stopper(&self) -> io::Result<Stopper> {
        self.socket.try_clone().map(Stopper)
    }

    fn ask(&mut self, request: &FileRequest) -> io::Result<()> {
        let mut frame = Vec::new();
        write_message(&mut frame, request)?;
        self.socket.write_all(&frame)
    }

    /// The next frame of an answer. An error message is an error.
    fn next(&mut self) -> io::Result<FileFrame<FileReply>> {
        match read_frame(&mut self.input)? {
            Some(FileFrame::Message(FileReply::Error { message })) => {
                Err(io::Error::other(message))
            }
            Some(frame) => Ok(frame),
            None => Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }

    /// What is in a folder, in no order.
    pub fn list(&mut self, path: &[Name]) -> io::Result<Vec<Entry>> {
        self.ask(&FileRequest::List {
            path: path.to_vec(),
        })?;
        let mut all = Vec::new();
        loop {
            match self.next()? {
                FileFrame::Message(FileReply::Entries { entries }) => all.extend(entries),
                FileFrame::Message(FileReply::Done) => return Ok(all),
                _ => return Err(unexpected()),
            }
        }
    }

    /// A file, and its first `limit` bytes.
    pub fn read(&mut self, path: &[Name], limit: u64) -> io::Result<(Entry, Vec<u8>)> {
        self.ask(&FileRequest::Read {
            path: path.to_vec(),
            limit,
        })?;
        let FileFrame::Message(FileReply::Item { entry, .. }) = self.next()? else {
            return Err(unexpected());
        };
        let mut bytes = Vec::new();
        loop {
            match self.next()? {
                FileFrame::Data(data) if ((bytes.len() + data.len()) as u64) <= limit => {
                    bytes.extend(data);
                }
                FileFrame::Message(FileReply::Done) => return Ok((entry, bytes)),
                _ => return Err(unexpected()),
            }
        }
    }

    /// Copies a file or a folder to `to`, telling how far it is. A folder must
    /// not be there yet; a file takes the place of one that is, once it is
    /// whole. If it fails, nothing of it stays.
    pub fn copy(
        &mut self,
        path: &[Name],
        to: &Path,
        mut progress: impl FnMut(&Copied),
    ) -> io::Result<Copied> {
        self.ask(&FileRequest::Copy {
            path: path.to_vec(),
        })?;
        let mut writing = Writing::new(to);
        let result = loop {
            let frame = match self.next() {
                Ok(frame) => frame,
                Err(error) => break Err(error),
            };
            let done = match frame {
                FileFrame::Message(FileReply::Item { path, entry }) => writing.item(&path, &entry),
                FileFrame::Data(data) => writing.data(&data),
                FileFrame::Message(FileReply::LeftOut { path, why }) => {
                    writing.left_out(&path, why);
                    Ok(())
                }
                FileFrame::Message(FileReply::Done) => break writing.end(),
                FileFrame::Message(_) => Err(unexpected()),
            };
            if let Err(error) = done {
                break Err(error);
            }
            progress(&writing.copied);
        };
        if result.is_err() {
            writing.undo();
        }
        result.map(|()| writing.copied)
    }
}

fn unexpected() -> io::Error {
    io::Error::other("the guest answered something else")
}

/// The most of a file that is read to be shown.
const SHOWN: u64 = 512 * 1024;

/// A file, to be looked at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub entry: Entry,
    /// `None` for a file that is not text.
    pub lines: Option<Vec<String>>,
    /// Whether there is more of it.
    pub cut: bool,
}

/// Looks at what is at `path`, which is a file.
pub(crate) fn show(control: &Path, place: &Place, path: &[Name]) -> io::Result<Shown> {
    let (entry, bytes) = Files::open(control, place, false)?.read(path, SHOWN)?;
    let cut = bytes.len() as u64 == SHOWN && entry.size > SHOWN;
    Ok(Shown {
        lines: lines(&bytes, cut),
        entry,
        cut,
    })
}

/// The lines of a text; the last one is left out when it is `cut`. `None` for
/// what is not text.
fn lines(bytes: &[u8], cut: bool) -> Option<Vec<String>> {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        // Cut in the middle of a character.
        Err(error) if cut && error.error_len().is_none() => {
            std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()?
        }
        Err(_) => return None,
    };
    if text.contains('\0') {
        return None;
    }
    let mut lines: Vec<_> = text.lines().map(str::to_owned).collect();
    if cut && lines.len() > 1 && !text.ends_with('\n') {
        lines.pop();
    }
    Some(lines)
}

/// How far a copy is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Copied {
    /// Files and symlinks.
    pub files: u64,
    pub bytes: u64,
    /// What could not be copied: where it is, and why.
    pub left_out: Vec<(String, String)>,
}

/// A copy on its way to the disk. It writes only in folders it made itself,
/// so nothing the guest says leads it elsewhere.
struct Writing {
    to: PathBuf,
    /// The file `to`, until it is whole.
    partial: Option<PathBuf>,
    made: HashSet<FilePath>,
    /// The folders and what they are to be like once nothing goes in them any
    /// more.
    folders: Vec<(PathBuf, Entry)>,
    /// The file that bytes go to. `None` for one that was left out.
    open: Option<(File, Entry)>,
    copied: Copied,
}

impl Writing {
    fn new(to: &Path) -> Self {
        Self {
            to: to.to_path_buf(),
            partial: None,
            made: HashSet::new(),
            folders: Vec::new(),
            open: None,
            copied: Copied::default(),
        }
    }

    fn left_out(&mut self, path: &[Name], why: String) {
        let names: Vec<_> = path.iter().map(Name::to_string).collect();
        self.copied.left_out.push((names.join("/"), why));
    }

    fn item(&mut self, path: &FilePath, entry: &Entry) -> io::Result<()> {
        self.close()?;
        let Some((name, parent)) = path.split_last() else {
            return self.first(entry);
        };
        if !name.is_plain() || self.partial.is_some() {
            return Err(unexpected());
        }
        // Below something left out, or that is not a folder.
        if !self.made.contains(parent) {
            return Ok(());
        }
        let Some(place) = below(&self.to, path) else {
            self.left_out(path, "this system has no such names".into());
            return Ok(());
        };
        let done = match entry.kind {
            // Only the user goes in until the copy is done.
            FileKind::Folder => new_private_folder(&place).map(|()| {
                self.made.insert(path.clone());
                self.folders.push((place, entry.clone()));
            }),
            FileKind::File => File::create_new(&place).map(|file| {
                self.open = Some((file, entry.clone()));
                self.copied.files += 1;
            }),
            FileKind::Link => make_link(entry, &place).map(|()| self.copied.files += 1),
            FileKind::Other => Err(unexpected()),
        };
        match done {
            // Two names that are one here, where case makes no difference.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                self.left_out(path, "another file has this name here".into());
                Ok(())
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::InvalidFilename
                        | io::ErrorKind::InvalidInput
                        | io::ErrorKind::Unsupported
                ) =>
            {
                self.left_out(path, error.to_string());
                Ok(())
            }
            done => done,
        }
    }

    /// What was asked for itself.
    fn first(&mut self, entry: &Entry) -> io::Result<()> {
        if self.partial.is_some() || !self.made.is_empty() {
            return Err(unexpected());
        }
        match entry.kind {
            FileKind::Folder => {
                new_private_folder(&self.to)?;
                self.made.insert(FilePath::new());
                self.folders.push((self.to.clone(), entry.clone()));
            }
            FileKind::File => {
                files::can_replace(&self.to)?;
                let mut name = self.to.file_name().unwrap_or_default().to_owned();
                name.push(".partial");
                let partial = self.to.with_file_name(name);
                let file = File::create_new(&partial)?;
                self.partial = Some(partial);
                self.open = Some((file, entry.clone()));
                self.copied.files += 1;
            }
            FileKind::Link | FileKind::Other => return Err(unexpected()),
        }
        Ok(())
    }

    fn data(&mut self, data: &[u8]) -> io::Result<()> {
        if let Some((file, _)) = &mut self.open {
            file.write_all(data)?;
            self.copied.bytes += data.len() as u64;
        }
        Ok(())
    }

    fn close(&mut self) -> io::Result<()> {
        if let Some((file, entry)) = self.open.take() {
            finish(&file, &entry)?;
        }
        Ok(())
    }

    fn end(&mut self) -> io::Result<()> {
        self.close()?;
        if let Some(partial) = &self.partial {
            files::replace(partial, &self.to)?;
            self.partial = None;
            return Ok(());
        }
        if self.made.is_empty() {
            // The only thing asked for was left out.
            let why = self.copied.left_out.pop().map(|(_, why)| why);
            return Err(io::Error::other(why.unwrap_or_default()));
        }
        // The inner ones first: each write in a folder is a new time for it.
        for (folder, entry) in self.folders.drain(..).rev() {
            // What only looks different is no reason to throw the copy away.
            if let Ok(open) = File::open(&folder) {
                let _ = finish(&open, &entry);
            }
        }
        Ok(())
    }

    /// Takes back what was written, and nothing else.
    fn undo(&mut self) {
        self.open = None;
        if let Some(partial) = &self.partial {
            let _ = fs::remove_file(partial);
        } else if !self.made.is_empty() {
            let _ = fs::remove_dir_all(&self.to);
        }
    }
}

/// `path` under `to`. `None` for names this system cannot have.
fn below(to: &Path, path: &[Name]) -> Option<PathBuf> {
    let mut place = to.to_path_buf();
    for name in path {
        #[cfg(unix)]
        let name: &std::ffi::OsStr = std::os::unix::ffi::OsStrExt::from_bytes(name.bytes());
        #[cfg(not(unix))]
        let name = match name {
            Name::Text(name) if windows_has(name) => name,
            _ => return None,
        };
        place.push(name);
    }
    Some(place)
}

/// Whether a file can have this name on Windows, and keep it: a drive or a stream of another
/// file is none, what is written to a device is gone, and a dot or a space at the end is
/// taken off.
#[cfg(any(windows, test))]
fn windows_has(name: &str) -> bool {
    let is_odd = |c: char| c < ' ' || r#"<>:"/\|?*"#.contains(c);
    if name.is_empty() || name.contains(is_odd) || name.ends_with(['.', ' ']) {
        return false;
    }
    // Also with an ending, on some versions.
    let first = name.split('.').next().unwrap_or_default().trim_end();
    let first = first.to_ascii_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&&*first) {
        return false;
    }
    let port = first
        .strip_prefix("COM")
        .or_else(|| first.strip_prefix("LPT"));
    let mut number = port.unwrap_or_default().chars();
    let is_number = |c: char| c.is_ascii_digit() || "\u{b9}\u{b2}\u{b3}".contains(c);
    !matches!((number.next(), number.next()), (Some(one), None) if is_number(one))
}

#[cfg(unix)]
fn make_link(entry: &Entry, place: &Path) -> io::Result<()> {
    let link = entry.link.as_ref().ok_or_else(unexpected)?;
    let to: &std::ffi::OsStr = std::os::unix::ffi::OsStrExt::from_bytes(link.to.bytes());
    std::os::unix::fs::symlink(to, place)
}

#[cfg(not(unix))]
fn make_link(_: &Entry, _: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "symlinks are not copied here",
    ))
}

/// Its time and permissions. The user keeps being able to change and delete
/// it, and it runs as nobody else.
fn finish(file: &File, entry: &Entry) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let own = if entry.kind == FileKind::Folder {
            0o700
        } else {
            0o600
        };
        file.set_permissions(fs::Permissions::from_mode(entry.mode & 0o777 | own))?;
    }
    let since = Duration::from_secs(u64::try_from(entry.modified).unwrap_or(0));
    // Not every disk keeps times, which is no reason to stop.
    let _ = file.set_modified(SystemTime::UNIX_EPOCH + since);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_windows_does_not_have() {
        for name in [
            "a.txt",
            ".env",
            "nul-1",
            "console",
            "com",
            "COM10",
            "lpt",
            "a b",
            "caf\u{e9}",
        ] {
            assert!(windows_has(name), "{name}");
        }
        for name in [
            "",
            ".",
            "..",
            "NUL",
            "nul.txt",
            "Con",
            "aux.tar.gz",
            "COM1",
            "lpt9.log",
            "COM\u{b2}",
            "NUL .txt",
            "dot.",
            "space ",
            "c:x",
            r"a\b",
            "what?",
            "a|b",
            "new\nline",
        ] {
            assert!(!windows_has(name), "{name}");
        }
    }

    fn entry(kind: FileKind) -> Entry {
        Entry {
            name: Name::new(b"x"),
            kind,
            size: 0,
            mode: 0o4555,
            uid: 0,
            gid: 0,
            modified: 1_000_000_000,
            link: (kind == FileKind::Link).then(|| Link {
                to: Name::new(b"/etc"),
                leads_to: None,
            }),
        }
    }

    fn path(names: &[&str]) -> FilePath {
        names
            .iter()
            .map(|name| Name::new(name.as_bytes()))
            .collect()
    }

    fn folder(name: &str) -> PathBuf {
        let folder =
            std::env::temp_dir().join(format!("hidecore-files-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_stays_where_it_belongs() {
        use std::os::unix::fs::PermissionsExt;
        let dir = folder("stays");
        let to = dir.join("copy");
        let mut writing = Writing::new(&to);
        writing.item(&path(&[]), &entry(FileKind::Folder)).unwrap();
        writing
            .item(&path(&["etc"]), &entry(FileKind::Link))
            .unwrap();
        // Through the symlink, or in a folder nobody announced: not written.
        writing
            .item(&path(&["etc", "hidecore-test"]), &entry(FileKind::File))
            .unwrap();
        writing.data(b"bad").unwrap();
        writing
            .item(&path(&["no", "file"]), &entry(FileKind::File))
            .unwrap();
        assert!(!Path::new("/etc/hidecore-test").exists() && !to.join("no").exists());
        for name in ["..", ".", "", "a/b"] {
            assert!(
                writing
                    .item(&path(&[name]), &entry(FileKind::File))
                    .is_err(),
                "{name:?}"
            );
        }
        writing
            .item(&path(&["bin"]), &entry(FileKind::File))
            .unwrap();
        writing.data(b"good").unwrap();
        // As two names that differ in case do on a Mac.
        writing
            .item(&path(&["bin"]), &entry(FileKind::File))
            .unwrap();
        writing.data(b"lost").unwrap();
        writing.end().unwrap();
        assert_eq!(fs::read(to.join("bin")).unwrap(), b"good");
        let status = to.join("bin").metadata().unwrap();
        assert_eq!(
            status.permissions().mode() & 0o7777,
            0o755,
            "not setuid, and the user's"
        );
        assert_eq!(
            to.metadata().unwrap().modified().unwrap(),
            SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000)
        );
        assert_eq!(writing.copied.left_out.len(), 1);
        assert_eq!(writing.copied.bytes, 4);

        // What is there already stays as it is.
        let mut again = Writing::new(&to);
        assert!(again.item(&path(&[]), &entry(FileKind::Folder)).is_err());
        again.undo();
        assert!(to.join("bin").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn what_is_text() {
        let of = |bytes: &[u8], cut| lines(bytes, cut).map(|lines| lines.join("|"));
        assert_eq!(of(b"one\r\n\ttwo\n", false).unwrap(), "one|\ttwo");
        assert_eq!(of(b"", false).unwrap(), "");
        assert_eq!(of(b"\x7fELF\0", false), None);
        assert_eq!(of(b"caf\xe9 com", false), None);
        // Whole lines only, and a character cut in two is no reason.
        assert_eq!(of(b"one\ntw", true).unwrap(), "one");
        assert_eq!(
            of("one\né".as_bytes().split_last().unwrap().1, true).unwrap(),
            "one"
        );
        assert_eq!(of(b"only", true).unwrap(), "only");
    }

    #[test]
    fn a_file_takes_its_place_once_it_is_whole() {
        let dir = folder("whole");
        let to = dir.join("notes.txt");
        fs::write(&to, "old").unwrap();
        let mut writing = Writing::new(&to);
        writing.item(&path(&[]), &entry(FileKind::File)).unwrap();
        writing.data(b"new").unwrap();
        assert_eq!(fs::read(&to).unwrap(), b"old");
        writing.undo();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let mut writing = Writing::new(&to);
        writing.item(&path(&[]), &entry(FileKind::File)).unwrap();
        writing.data(b"new").unwrap();
        writing.end().unwrap();
        assert_eq!(fs::read(&to).unwrap(), b"new");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
