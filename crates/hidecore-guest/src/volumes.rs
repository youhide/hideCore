//! Copies volumes for the app (ADR 0044): out to it, in from it, and one into another. What
//! there is goes through a `tar` (`tape.rs`), so owners, attributes and holes stay.
//!
//! A new volume is filled in a folder of its own beside Docker's. Once that is whole, Docker
//! makes the volume, and the folder takes the place of its empty one. Until then nobody sees
//! any of it.

use crate::remove::remove_all;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use bollard::Docker;
use bollard::models::VolumeCreateRequest;
use bollard::query_parameters::RemoveVolumeOptions;
use flate2::Compression;
use flate2::read::MultiGzDecoder;
use flate2::write::GzEncoder;
use hidecore_core::files::{FileFrame, read_frame, write_data, write_message};
use hidecore_core::volumes::{NewVolume, PIECE, VolumeJob, VolumeReply, VolumeRequest, is_name};

pub mod kept;

use crate::places::{Engine, refused};
use crate::tape::{self, CHANGED};

/// Between two words about how far it is.
const TELL: Duration = Duration::from_millis(100);

/// The longest that one given up keeps its name.
const GOES: Duration = Duration::from_secs(3);

/// In the folder of a volume to be: its files, and the mark that they are whole, which is as
/// old as that is.
const FILES: &str = "files";
const WHOLE: &str = "whole";

/// Where Docker has a volume's files, in the volume's folder, and beside it the options of
/// one whose files are elsewhere.
const DATA: &str = "_data";
const OPTIONS: &str = "opts.json";

/// Does one job and says how it went. An error is one of the connection.
pub async fn serve(engine: &Engine, job: VolumeJob, stream: UnixStream) -> io::Result<()> {
    let stream = Arc::new(stream);
    let reply = match run(engine, job, &stream).await {
        Ok(changed) => VolumeReply::Done { changed },
        Err(error) => VolumeReply::Error {
            message: error.to_string(),
        },
    };
    blocking(move || {
        write_message(&mut &*stream, &reply)?;
        // The app may be sending still. It closes the connection once it has read this.
        io::copy(&mut &*stream, &mut io::sink()).map(drop)
    })
    .await
}

/// What waits for disks and for the app is off the runtime.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(io::Error::other)?
}

/// Returns what changed while it was read, if that is no error.
async fn run(
    engine: &Engine,
    job: VolumeJob,
    stream: &Arc<UnixStream>,
) -> io::Result<Option<String>> {
    let docker = engine.docker()?;
    let (system, stream) = (engine.system.clone(), stream.clone());
    match job {
        VolumeJob::Read { volume, gzip } => {
            let from = source(engine, &docker, &volume).await?;
            blocking(move || hand_out(&system, &from, gzip, &stream)).await
        }
        VolumeJob::Make { new, gzip } => {
            make(engine, &docker, new, move |to| {
                take_in(&system, to, gzip, &stream).map(|()| None)
            })
            .await
        }
        VolumeJob::Duplicate {
            volume,
            new,
            as_it_is,
        } => {
            let from = source(engine, &docker, &volume).await?;
            make(engine, &docker, new, move |to| {
                carry_over(&system, &from, to, as_it_is, &stream)
            })
            .await
        }
    }
}

/// Where the files of a volume are, for this process.
async fn source(engine: &Engine, docker: &Docker, name: &str) -> io::Result<PathBuf> {
    let volume = docker.inspect_volume(name).await.map_err(refused)?;
    if volume.driver != "local" || volume.options.contains_key("device") {
        return Err(io::Error::other(
            "its files are there only while a container uses it",
        ));
    }
    Ok((engine.here)(Path::new(&volume.mountpoint)))
}

fn already_there(name: &str) -> io::Error {
    io::Error::other(format!("there is a volume named {name} already"))
}

async fn check_new(docker: &Docker, name: &str) -> io::Result<()> {
    use bollard::errors::Error;

    match docker.inspect_volume(name).await {
        Ok(_) => Err(already_there(name)),
        Err(Error::DockerResponseServerError {
            status_code: 404, ..
        }) => Ok(()),
        Err(error) => Err(refused(error)),
    }
}

/// Makes a volume of what `fill` puts into a folder.
async fn make(
    engine: &Engine,
    docker: &Docker,
    new: NewVolume,
    fill: impl FnOnce(&Path) -> io::Result<Option<String>> + Send + 'static,
) -> io::Result<Option<String>> {
    if !is_name(&new.name) {
        return Err(io::Error::other(format!("{:?} is no name", new.name)));
    }
    check_new(docker, &new.name).await?;
    let (filling, name) = (engine.filling.clone(), new.name.clone());
    let room = blocking(move || Room::new(&filling, &name).map(Arc::new)).await?;
    let filled = room.clone();
    let made = blocking(move || {
        let said = fill(&filled.files())?;
        filled.mark()?;
        Ok(said)
    });
    let made = match made.await {
        Ok(said) => hand_to_docker(engine, docker, new, &room)
            .await
            .map(|()| said),
        Err(error) => Err(error),
    };
    // There may be much to delete.
    blocking(move || {
        drop(room);
        Ok(())
    })
    .await?;
    made
}

async fn hand_to_docker(
    engine: &Engine,
    docker: &Docker,
    new: NewVolume,
    room: &Arc<Room>,
) -> io::Result<()> {
    let name = new.name;
    // It may be hours since it was looked for.
    check_new(docker, &name).await?;
    let request = VolumeCreateRequest {
        name: Some(name.clone()),
        driver: Some("local".into()),
        labels: Some(new.labels).filter(|labels| !labels.is_empty()),
        ..VolumeCreateRequest::default()
    };
    let volume = docker.create_volume(request).await.map_err(refused)?;
    let data = (engine.here)(Path::new(&volume.mountpoint));
    let room = room.clone();
    match blocking(move || room.move_to(&data)).await {
        Ok(true) => Ok(()),
        // Docker says the same of one that somebody made meanwhile.
        Ok(false) => Err(already_there(&name)),
        Err(error) => {
            // An empty volume must not pass for a whole one.
            let _ = docker
                .remove_volume(&name, None::<RemoveVolumeOptions>)
                .await;
            Err(error)
        }
    }
}

/// The folder of a volume to be. It goes with this.
struct Room(PathBuf);

impl Room {
    fn new(filling: &Path, name: &str) -> io::Result<Self> {
        fs::create_dir_all(filling)?;
        let folder = filling.join(name);
        let mut private = fs::DirBuilder::new();
        private.mode(0o700);
        // One that was just given up may take a moment to go.
        let deadline = Instant::now() + GOES;
        while let Err(error) = private.create(&folder) {
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
            if Instant::now() >= deadline {
                let message = format!("a volume named {name} is being made already");
                return Err(io::Error::other(message));
            }
            thread::sleep(Duration::from_millis(20));
        }
        let room = Self(folder);
        // As Docker makes them, if the tar does not say otherwise.
        fs::DirBuilder::new().mode(0o755).create(room.files())?;
        Ok(room)
    }

    fn files(&self) -> PathBuf {
        self.0.join(FILES)
    }

    /// Notes that the files are whole, once they are on the disk.
    fn mark(&self) -> io::Result<()> {
        rustix::fs::syncfs(File::open(&self.0)?)?;
        File::create(self.0.join(WHOLE))?.sync_all()?;
        File::open(&self.0)?.sync_all()
    }

    /// Puts the files in the place of a volume's, if that was made for them: `false` if not.
    fn move_to(&self, data: &Path) -> io::Result<bool> {
        if !is_for(&self.0, data)? {
            return Ok(false);
        }
        // Over a folder that is empty, and only over such a one.
        match fs::rename(self.files(), data) {
            Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => return Ok(false),
            moved => moved?,
        }
        let folder = data.parent().unwrap_or(data);
        File::open(folder)?.sync_all()?;
        Ok(true)
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        static GONE: AtomicU64 = AtomicU64::new(0);

        // Its name is free at once, however long the rest takes. No volume has a name with
        // a dot in front.
        let gone = format!(".{}", GONE.fetch_add(1, Ordering::Relaxed));
        let gone = self.0.with_file_name(gone);
        let folder = match fs::rename(&self.0, &gone) {
            Ok(()) => &gone,
            Err(_) => &self.0,
        };
        let _ = remove_all(folder);
    }
}

/// Whether Docker made the empty volume with this `data` for the files in `room`: it did so
/// after those were whole, and before that there was none with the name.
fn is_for(room: &Path, data: &Path) -> io::Result<bool> {
    let made = |path: &Path| fs::metadata(path).map(|it| (it.mtime(), it.mtime_nsec()));
    let folder = data.parent().unwrap_or(data);
    let is_empty = fs::read_dir(data)?.next().is_none();
    Ok(is_empty && !folder.join(OPTIONS).exists() && made(folder)? >= made(&room.join(WHOLE))?)
}

/// Sees to what a crash left in `filling`, before Docker starts on the `volumes` beside it.
/// What was whole goes where Docker had just made its volume; the rest goes away. Returns
/// what was done.
pub fn recover(filling: &Path, volumes: &Path) -> io::Result<Vec<String>> {
    let left = match fs::read_dir(filling) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        left => left?,
    };
    let mut done = Vec::new();
    for one in left {
        let one = one?;
        let name = one.file_name();
        if name.as_encoded_bytes().starts_with(b".") {
            // It was going already.
            remove_all(&one.path())?;
            continue;
        }
        let room = Room(one.path());
        // Without the mark, or without a volume, there is nothing to finish.
        let finished = room.move_to(&volumes.join(&name).join(DATA));
        let how = if matches!(finished, Ok(true)) {
            "is whole now"
        } else {
            "was not finished, and is given up"
        };
        done.push(format!("the volume {} {how}", name.display()));
    }
    Ok(done)
}

/// Sends a volume's tar to the app.
fn hand_out(
    system: &Path,
    from: &Path,
    gzip: bool,
    stream: &UnixStream,
) -> io::Result<Option<String>> {
    let mut tar = tape::read(system, from)?;
    let mut output = tar.output.take().expect("it reads");
    let sent = (|| {
        write_message(&mut &*stream, &VolumeReply::Ready)?;
        let mut pieces = BufWriter::with_capacity(PIECE, Pieces(stream));
        if gzip {
            let mut packed = GzEncoder::new(&mut pieces, Compression::default());
            carry(&mut output, &mut packed, |_| Ok(()))?;
            packed.finish()?;
        } else {
            carry(&mut output, &mut pieces, |_| Ok(()))?;
        }
        pieces.flush()
    })();
    if let Err(error) = sent {
        tar.kill();
        return Err(error);
    }
    match tar.end()? {
        (0, _) => Ok(None),
        (CHANGED, said) => Ok(Some(said)),
        (code, said) => Err(reading_failed(code, &said)),
    }
}

fn reading_failed(code: i32, said: &str) -> io::Error {
    io::Error::other(format!("reading it failed ({code}): {said}"))
}

/// Unpacks the tar that the app sends.
fn take_in(system: &Path, to: &Path, gzip: bool, stream: &UnixStream) -> io::Result<()> {
    write_message(&mut &*stream, &VolumeReply::Ready)?;
    let mut sent = Sent {
        frames: BufReader::with_capacity(PIECE, stream),
        piece: io::Cursor::default(),
        is_whole: false,
    };
    if gzip {
        unpack(system, to, &mut MultiGzDecoder::new(sent), |_| Ok(()))
    } else {
        unpack(system, to, &mut sent, |_| Ok(()))
    }
}

/// Copies a volume's files into a folder, and tells the app how far it is.
fn carry_over(
    system: &Path,
    from: &Path,
    to: &Path,
    as_it_is: bool,
    stream: &UnixStream,
) -> io::Result<Option<String>> {
    write_message(&mut &*stream, &VolumeReply::Ready)?;
    let mut tar = tape::read(system, from)?;
    let mut whole = Whole {
        output: tar.output.take().expect("it reads"),
        tar: Some(tar),
        as_it_is,
        changed: None,
    };
    let mut told = Instant::now();
    let copied = unpack(system, to, &mut whole, |bytes| {
        if told.elapsed() < TELL {
            return Ok(());
        }
        told = Instant::now();
        // Whoever left does not take it, and that is the end.
        write_message(&mut &*stream, &VolumeReply::At { bytes })
    });
    if let Some(tar) = whole.tar.take() {
        tar.kill();
    }
    copied.map(|()| whole.changed)
}

/// Unpacks a tar into a folder.
fn unpack(
    system: &Path,
    to: &Path,
    from: &mut impl Read,
    progress: impl FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    let mut tar = tape::write(system, to)?;
    let mut input = Input {
        pipe: tar.input.take().expect("it writes"),
        is_closed: false,
    };
    let fed = carry(from, &mut input, progress);
    let closed = input.is_closed;
    if fed.is_err() && !closed {
        // Before its input ends, which would look like the end of the tar.
        tar.kill();
        return fed;
    }
    drop(input);
    match (tar.end()?, fed) {
        ((0, _), fed) => fed,
        // It says why it took no more.
        ((code, said), _) => Err(io::Error::other(format!(
            "writing it failed ({code}): {said}"
        ))),
    }
}

/// Copies all there is, and tells how much that is after each piece.
fn carry(
    from: &mut impl Read,
    to: &mut impl Write,
    mut progress: impl FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    let mut piece = vec![0; PIECE];
    let mut bytes = 0;
    loop {
        let len = match from.read(&mut piece) {
            Ok(0) => return Ok(()),
            Ok(len) => len,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        to.write_all(&piece[..len])?;
        bytes += len as u64;
        progress(bytes)?;
    }
}

/// What a `tar` is given, which remembers whether it took no more.
struct Input {
    pipe: io::PipeWriter,
    is_closed: bool,
}

impl Write for Input {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.pipe.write(bytes);
        let gone = |error: &io::Error| error.kind() == io::ErrorKind::BrokenPipe;
        self.is_closed |= written.as_ref().is_err_and(gone);
        written
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// What a `tar` hands out, whose end is an error if the `tar` ended badly.
struct Whole {
    output: io::PipeReader,
    tar: Option<tape::Tar>,
    as_it_is: bool,
    changed: Option<String>,
}

impl Read for Whole {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let len = self.output.read(buffer)?;
        if len > 0 || buffer.is_empty() {
            return Ok(len);
        }
        let Some(tar) = self.tar.take() else {
            return Ok(0);
        };
        match tar.end()? {
            (0, _) => {}
            (CHANGED, said) if self.as_it_is => self.changed = Some(said),
            (CHANGED, said) => {
                return Err(io::Error::other(format!(
                    "its files changed during the copy: {said}"
                )));
            }
            (code, said) => return Err(reading_failed(code, &said)),
        }
        Ok(0)
    }
}

/// Sends what is written as frames.
struct Pieces<'a>(&'a UnixStream);

impl Write for Pieces<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let piece = &bytes[..bytes.len().min(PIECE)];
        write_data(&mut self.0, piece)?;
        Ok(piece.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// What the app sends, up to its word that this was all.
struct Sent<'a> {
    frames: BufReader<&'a UnixStream>,
    piece: io::Cursor<Vec<u8>>,
    is_whole: bool,
}

impl Read for Sent<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            match self.piece.read(buffer)? {
                0 if self.is_whole => return Ok(0),
                0 => {}
                len => return Ok(len),
            }
            match read_frame::<VolumeRequest>(&mut self.frames)? {
                Some(FileFrame::Data(piece)) => self.piece = io::Cursor::new(piece),
                Some(FileFrame::Message(VolumeRequest::End)) => self.is_whole = true,
                // It left: half a tar can look like a whole one.
                None => return Err(io::Error::other("it was given up")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder with what a crash left, and Docker's beside it.
    struct Left {
        folder: tempfile::TempDir,
        filling: PathBuf,
        volumes: PathBuf,
    }

    impl Left {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let (filling, volumes) = (folder.path().join("filling"), folder.path().join("volumes"));
            Self {
                folder,
                filling,
                volumes,
            }
        }

        fn fill(&self, name: &str, is_whole: bool) {
            let room = Room::new(&self.filling, name).unwrap();
            fs::write(room.files().join("file"), name).unwrap();
            if is_whole {
                room.mark().unwrap();
            }
            // As when the VM goes.
            std::mem::forget(room);
        }

        /// As Docker does it.
        fn make(&self, name: &str) -> PathBuf {
            let data = self.volumes.join(name).join(DATA);
            fs::create_dir_all(&data).unwrap();
            data
        }
    }

    #[test]
    fn a_crash_leaves_a_whole_volume_or_none() {
        let left = Left::new();
        assert!(recover(&left.filling, &left.volumes).unwrap().is_empty());

        // Somebody's from before, without files, and only the mark says so.
        let before = left.make("before");
        thread::sleep(Duration::from_millis(20));
        left.fill("before", true);
        left.fill("halfway", false);
        let halfway = left.make("halfway");
        left.fill("never", true);
        for name in ["moved", "used", "elsewhere"] {
            left.fill(name, true);
        }
        thread::sleep(Duration::from_millis(20));
        let moved = left.make("moved");
        let used = left.make("used");
        fs::write(used.join("mine"), "").unwrap();
        let elsewhere = left.make("elsewhere");
        fs::write(left.volumes.join("elsewhere").join(OPTIONS), "{}").unwrap();
        // One that was going away.
        fs::create_dir(left.filling.join(".7")).unwrap();

        let mut done = recover(&left.filling, &left.volumes).unwrap();
        done.sort();
        assert_eq!(done.len(), 6);
        let whole: Vec<_> = done.iter().filter(|done| done.contains("whole")).collect();
        assert_eq!(whole, ["the volume moved is whole now"]);
        assert_eq!(fs::read_to_string(moved.join("file")).unwrap(), "moved");
        for data in [before, halfway, elsewhere] {
            assert_eq!(fs::read_dir(data).unwrap().count(), 0);
        }
        assert_eq!(fs::read_dir(used).unwrap().count(), 1);
        assert!(!left.volumes.join("never").exists());
        assert_eq!(fs::read_dir(&left.filling).unwrap().count(), 0);
        drop(left.folder);
    }

    #[test]
    fn one_name_is_made_once_at_a_time() {
        let left = Left::new();
        let first = Room::new(&left.filling, "data").unwrap();
        let error = Room::new(&left.filling, "data").err().unwrap();
        assert!(error.to_string().contains("being made already"));
        drop(first);
        Room::new(&left.filling, "data").unwrap();
    }

    #[test]
    fn half_of_what_was_sent_is_not_the_whole() {
        let (app, agent) = UnixStream::pair().unwrap();
        write_data(&mut &app, b"half").unwrap();
        drop(app);
        let mut sent = Sent {
            frames: BufReader::new(&agent),
            piece: io::Cursor::default(),
            is_whole: false,
        };
        let mut all = Vec::new();
        let error = sent.read_to_end(&mut all).unwrap_err();
        assert_eq!(
            (&all[..], &*error.to_string()),
            (&b"half"[..], "it was given up")
        );
    }
}
