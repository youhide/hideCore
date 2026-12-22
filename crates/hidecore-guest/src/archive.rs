//! A system that comes as one archive with a signature, not as a container
//! image (ADR 0023, 2): fetched, checked, and only then unpacked.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use sha2::{Digest, Sha512};
use ureq::http::{StatusCode, header};
use ureq::typestate::WithoutBody;
use ureq::{Agent, RequestBuilder, ResponseExt};

use crate::signed::{self, Signed};

/// How often in a row a download may break without a byte more.
const TRIES: u32 = 5;

/// The longest a server may say nothing.
const SILENCE: Duration = Duration::from_secs(30);

/// How soon giving up is noticed.
const LOOK: Duration = Duration::from_millis(100);

/// More than this is no system: how long it is says somebody on a line without
/// TLS, and it is on the disk before its signature can be checked. The one of
/// August 2026 has 829 MB.
const LONGEST: u64 = 2 << 30;

/// A signature is a few hundred bytes.
const LONGEST_SIGNATURE: u64 = 16 * 1024;

/// What a machine has no use for: it runs on the VM's kernel.
const LEFT_OUT: [&str; 3] = ["boot", "usr/lib/firmware", "usr/lib/modules"];

/// Fetches the archive at `url` into the file `to`, and its signature from
/// beside it, and checks the one by the other. An archive that is not good, or
/// was signed before `not_before`, is refused; when it was signed is returned. `on` hears of the bytes that are
/// there and of how many there will be, and `stop` gives up.
pub fn fetch(
    url: &str,
    key: &[u8],
    not_before: u32,
    to: &Path,
    on: &mut dyn FnMut(u64, u64),
    stop: &dyn Fn() -> bool,
) -> io::Result<Signed> {
    fetch_with(SILENCE, url, key, not_before, to, on, stop)
}

fn fetch_with(
    silence: Duration,
    url: &str,
    key: &[u8],
    not_before: u32,
    to: &Path,
    on: &mut dyn FnMut(u64, u64),
    stop: &dyn Fn() -> bool,
) -> io::Result<Signed> {
    let agent: Agent = Agent::config_builder()
        .timeout_connect(Some(silence))
        .timeout_recv_response(Some(silence))
        .timeout_per_read(Some(silence))
        .user_agent(concat!("hideCore/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(to)?;
    let mut fetching = Fetching::default();
    let mut tries = 0;
    let mut most = 0;
    loop {
        match fetching.go_on(&agent, url, &mut file, on, stop) {
            Ok(()) => break,
            Err(error) if stop() => return Err(error),
            Err(error) => {
                // Bytes that were there before do not count: a server that has
                // another file each time would go on for ever.
                tries = if fetching.have > most { 1 } else { tries + 1 };
                most = most.max(fetching.have);
                if tries >= TRIES || is_final(&error) {
                    return Err(error);
                }
                pause(Duration::from_secs(1), stop)?;
            }
        }
    }
    // From the same mirror: another may have another archive.
    let from = fetching.mirror.as_deref().unwrap_or(url);
    let mut signature = Vec::new();
    let answer = Answer::to(agent.get(format!("{from}.sig")), stop)?;
    while let Some(piece) = answer.piece(stop)? {
        signature.extend(piece);
        if signature.len() as u64 > LONGEST_SIGNATURE {
            return Err(too_long("its signature"));
        }
    }

    // As it is on the disk now, not as it went by.
    file.seek(SeekFrom::Start(0))?;
    let mut hash = Sha512::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        if stop() {
            return Err(given_up());
        }
        match file.read(&mut buffer)? {
            0 => break,
            read => hash.update(&buffer[..read]),
        }
    }
    let signed = signed::check(hash, &signature, key)?;
    if signed.at < not_before {
        // A good signature stays good for ever: whoever is on the way could
        // hand out an old system, with holes that are known by now.
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "it is older than one that was there before",
        ));
    }
    Ok(signed)
}

fn given_up() -> io::Error {
    io::Error::other("given up")
}

fn too_long(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::FileTooLarge,
        format!("{what} is longer than one can be"),
    )
}

/// Whether trying again is of no use.
fn is_final(error: &io::Error) -> bool {
    use io::ErrorKind::{FileTooLarge, StorageFull};
    matches!(error.kind(), FileTooLarge | StorageFull)
}

fn pause(time: Duration, stop: &dyn Fn() -> bool) -> io::Result<()> {
    let until = Instant::now() + time;
    while Instant::now() < until {
        if stop() {
            return Err(given_up());
        }
        std::thread::sleep(LOOK);
    }
    Ok(())
}

/// What a server says, read on a thread of its own: a read from a server that
/// is silent waits, and giving up must not. The thread left behind ends with
/// its next piece, or when the silence was too long.
struct Answer {
    head: Head,
    pieces: Receiver<io::Result<Vec<u8>>>,
}

struct Head {
    status: StatusCode,
    len: Option<u64>,
    version: Option<String>,
    /// Where it came from in the end.
    from: String,
}

impl Answer {
    fn to(request: RequestBuilder<WithoutBody>, stop: &dyn Fn() -> bool) -> io::Result<Self> {
        let (tell_head, head) = mpsc::sync_channel(1);
        let (give, pieces) = mpsc::sync_channel(8);
        std::thread::spawn(move || {
            let answer = match request.call() {
                Ok(answer) => answer,
                Err(error) => {
                    let _ = tell_head.send(Err(io::Error::other(error)));
                    return;
                }
            };
            let said = |name| answer.headers().get(name)?.to_str().ok().map(str::to_owned);
            let head = Head {
                status: answer.status(),
                len: said(header::CONTENT_LENGTH).and_then(|len| len.parse().ok()),
                version: said(header::LAST_MODIFIED),
                from: answer.get_uri().to_string(),
            };
            if tell_head.send(Ok(head)).is_err() {
                return;
            }
            let mut body = answer.into_body().into_reader();
            let mut buffer = vec![0; 1 << 17];
            loop {
                let piece = match body.read(&mut buffer) {
                    Ok(0) => return,
                    Ok(read) => Ok(buffer[..read].to_vec()),
                    Err(error) => Err(error),
                };
                let is_last = piece.is_err();
                if give.send(piece).is_err() || is_last {
                    return;
                }
            }
        });
        let head = wait(&head, stop)?.ok_or(io::ErrorKind::UnexpectedEof)??;
        Ok(Self { head, pieces })
    }

    /// The next bytes, or nothing after the last.
    fn piece(&self, stop: &dyn Fn() -> bool) -> io::Result<Option<Vec<u8>>> {
        wait(&self.pieces, stop)?.transpose()
    }
}

/// Waits for what a thread says, or for its end.
fn wait<T>(from: &Receiver<T>, stop: &dyn Fn() -> bool) -> io::Result<Option<T>> {
    loop {
        if stop() {
            return Err(given_up());
        }
        match from.recv_timeout(LOOK) {
            Ok(said) => return Ok(Some(said)),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(None),
        }
    }
}

/// A download that may break and go on.
#[derive(Default)]
struct Fetching {
    have: u64,
    all: u64,
    /// By which the server knows that it is still the same file.
    version: Option<String>,
    /// The server the address led to. It is asked again, not the address:
    /// that may lead to another one, whose file has another date.
    mirror: Option<String>,
}

impl Fetching {
    fn go_on(
        &mut self,
        agent: &Agent,
        url: &str,
        file: &mut File,
        on: &mut dyn FnMut(u64, u64),
        stop: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        // If it does not answer, the next try is for the address again.
        let mirror = self.mirror.take();
        let mut request = agent.get(mirror.as_deref().unwrap_or(url));
        let version = self.version.as_ref().filter(|_| self.have > 0);
        let goes_on = version.is_some();
        if let Some(version) = version {
            request = request
                .header(header::RANGE, format!("bytes={}-", self.have))
                .header(header::IF_RANGE, version);
        }
        let answer = Answer::to(request, stop)?;
        if !goes_on || answer.head.status != StatusCode::PARTIAL_CONTENT {
            // From the start: the first time, or because it is another by now.
            let len = answer.head.len;
            let len = len.ok_or_else(|| io::Error::other("the server does not say how long"))?;
            if len > LONGEST {
                return Err(too_long("the archive"));
            }
            self.have = 0;
            self.all = len;
            self.version = answer.head.version.clone();
            file.set_len(0)?;
        }
        self.mirror = Some(answer.head.from.clone());
        file.seek(SeekFrom::Start(self.have))?;
        while self.have < self.all {
            let piece = answer.piece(stop)?.ok_or(io::ErrorKind::UnexpectedEof)?;
            if piece.len() as u64 > self.all - self.have {
                return Err(io::Error::other("the server sent more than it said"));
            }
            file.write_all(&piece)?;
            self.have += piece.len() as u64;
            on(self.have, self.all);
        }
        Ok(())
    }
}

/// Unpacks a gzipped tar archive into the new folder `to`, with the owners,
/// modes, times and attributes it has for its files, but without a kernel and
/// what belongs to one.
pub fn unpack(archive: File, to: &Path, stop: &dyn Fn() -> bool) -> io::Result<()> {
    fs::create_dir(to)?;
    let mut archive = tar::Archive::new(GzDecoder::new(BufReader::with_capacity(1 << 20, archive)));
    archive.set_preserve_permissions(true);
    archive.set_preserve_ownerships(true);
    archive.set_preserve_mtime(true);
    archive.set_unpack_xattrs(true);
    // Their times last: what is unpacked into a folder changes its own.
    let mut folders = Vec::new();
    for entry in archive.entries()? {
        if stop() {
            return Err(given_up());
        }
        let mut entry = entry?;
        if is_left_out(&entry.path()?) {
            continue;
        }
        if entry.header().entry_type().is_dir() {
            folders.push(entry);
            let folder = folders.last_mut().expect("just there");
            folder.unpack_in(to)?;
        } else {
            entry.unpack_in(to)?;
        }
    }
    for mut folder in folders {
        folder.unpack_in(to)?;
    }
    Ok(())
}

fn is_left_out(path: &Path) -> bool {
    let path: std::path::PathBuf = path
        .components()
        .filter(|part| matches!(part, Component::Normal(_)))
        .collect();
    // The folders themselves stay.
    LEFT_OUT
        .iter()
        .any(|out| path.starts_with(out) && path != Path::new(out))
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, Write};
    use std::net::{TcpListener, TcpStream};

    use super::*;

    const KEY: &[u8] = include_bytes!("signed/test.key");
    const SIGNATURE: &[u8] = include_bytes!("signed/test.sig");
    const FILE: &[u8] = b"what was signed\n";

    /// What the server in a test does.
    #[derive(Clone, Copy)]
    enum Server {
        /// Breaks off after a few bytes, and goes on where it is asked to.
        Breaks,
        /// Says nothing more after a few bytes, and goes on when asked again.
        FallsSilent,
        /// Says that the file is as long as this.
        Says(u64),
        /// Has another file each time, and breaks off.
        Changes,
    }

    const PIECE: usize = 6;

    fn serve(file: &'static [u8], server: Server) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for (number, client) in listener.incoming().enumerate() {
                std::thread::spawn(move || answer(client.unwrap(), file, server, number));
            }
        });
        format!("http://{address}/file")
    }

    fn answer(mut client: TcpStream, file: &[u8], server: Server, number: usize) -> io::Result<()> {
        let mut lines = BufReader::new(client.try_clone()?).lines();
        let first = lines.next().unwrap()?;
        // The address leads to a mirror, which is what has the files.
        if first.starts_with("GET /file ") {
            return write!(
                client,
                "HTTP/1.1 302 Found\r\nLocation: /mirror\r\nContent-Length: 0\r\n\
                 Connection: close\r\n\r\n"
            );
        }
        let (mut from, mut wanted) = (0, String::new());
        for line in lines {
            let line = line?;
            if line.is_empty() {
                break;
            }
            let (name, value) = line.split_once(": ").unwrap();
            match &*name.to_lowercase() {
                "range" => {
                    let range = value.strip_prefix("bytes=").unwrap();
                    from = range.trim_end_matches('-').parse().unwrap();
                }
                "if-range" => wanted = value.to_owned(),
                _ => {}
            }
        }
        let version = match server {
            Server::Changes => format!("version {number}"),
            _ => "Wed, 05 Aug 2026 12:41:36 GMT".to_owned(),
        };
        if wanted != version {
            from = 0;
        }
        let is_signature = first.contains("/mirror.sig ");
        let body = if is_signature {
            SIGNATURE
        } else {
            &file[from..]
        };
        let status = if from > 0 {
            "206 Partial Content"
        } else {
            "200 OK"
        };
        let len = match server {
            Server::Says(len) => len,
            _ => body.len() as u64,
        };
        write!(
            client,
            "HTTP/1.1 {status}\r\nContent-Length: {len}\r\nLast-Modified: {version}\r\n\
             Connection: close\r\n\r\n"
        )?;
        if is_signature {
            return client.write_all(body);
        }
        client.write_all(&body[..body.len().min(PIECE)])?;
        if matches!(server, Server::FallsSilent) {
            // Until the other side has enough of it.
            let _ = client.read(&mut [0]);
        }
        Ok(())
    }

    fn fetched(
        file: &'static [u8],
        server: Server,
        silence: Duration,
        not_before: u32,
        stop: &dyn Fn() -> bool,
    ) -> Result<Vec<u8>, String> {
        let folder = tempfile::tempdir().unwrap();
        let to = folder.path().join("file");
        let mut last = (0, 0);
        fetch_with(
            silence,
            &serve(file, server),
            KEY,
            not_before,
            &to,
            &mut |have, all| last = (have, all),
            stop,
        )
        .map_err(|error| error.to_string())?;
        assert_eq!(last, (file.len() as u64, file.len() as u64));
        Ok(fs::read(to).unwrap())
    }

    #[test]
    fn goes_on_where_it_broke_off_and_checks() {
        let fetched =
            |file, not_before| fetched(file, Server::Breaks, SILENCE, not_before, &|| false);
        assert_eq!(fetched(FILE, 0).unwrap(), FILE);
        let changed = fetched(b"what was SIGNED\n", 0).unwrap_err();
        assert!(changed.contains("another file"), "{changed}");
        let old = fetched(FILE, u32::MAX).unwrap_err();
        assert!(old.contains("older"), "{old}");
    }

    #[test]
    fn asks_again_when_a_server_falls_silent() {
        let silence = Duration::from_millis(300);
        let file = fetched(FILE, Server::FallsSilent, silence, 0, &|| false);
        assert_eq!(file.unwrap(), FILE);
    }

    #[test]
    fn can_be_given_up_while_a_server_is_silent() {
        let begin = Instant::now();
        let enough = || begin.elapsed() > Duration::from_millis(500);
        let error = fetched(FILE, Server::FallsSilent, SILENCE, 0, &enough).unwrap_err();
        assert_eq!(error, "given up");
        assert!(begin.elapsed() < SILENCE / 2, "{:?}", begin.elapsed());
    }

    #[test]
    fn takes_nothing_that_is_too_long_or_never_the_same() {
        let begin = Instant::now();
        let long = fetched(FILE, Server::Says(LONGEST + 1), SILENCE, 0, &|| false).unwrap_err();
        assert!(long.contains("longer"), "{long}");
        assert!(begin.elapsed() < Duration::from_secs(1), "tried again");
        assert!(fetched(FILE, Server::Changes, SILENCE, 0, &|| false).is_err());
    }

    #[test]
    fn unpacks_all_but_the_kernel() {
        let folder = tempfile::tempdir().unwrap();
        let from = folder.path().join("from");
        for path in ["boot/dtbs", "usr/lib/modules/7", "usr/lib/firmware", "etc"] {
            fs::create_dir_all(from.join(path)).unwrap();
        }
        for path in ["boot/Image", "usr/lib/modules/7/a.ko", "etc/passwd"] {
            fs::write(from.join(path), path).unwrap();
        }
        fs::hard_link(from.join("etc/passwd"), from.join("etc/passwd-")).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", from.join("usr/link")).unwrap();
        let packed = folder.path().join("a.tar.gz");
        let gzip = flate2::write::GzEncoder::new(
            File::create(&packed).unwrap(),
            flate2::Compression::fast(),
        );
        let mut tar = tar::Builder::new(gzip);
        tar.follow_symlinks(false);
        tar.append_dir_all(".", &from).unwrap();
        tar.into_inner().unwrap().finish().unwrap();
        let to = folder.path().join("to");
        // As root the owners are kept, which the test may not be allowed to do.
        unpack(File::open(&packed).unwrap(), &to, &|| false).unwrap();
        assert_eq!(
            fs::read_to_string(to.join("etc/passwd-")).unwrap(),
            "etc/passwd"
        );
        assert_eq!(
            fs::read_link(to.join("usr/link")).unwrap(),
            Path::new("/etc/passwd")
        );
        assert!(to.join("boot").is_dir() && to.join("usr/lib/modules").is_dir());
        assert!(!to.join("boot/Image").exists());
        assert!(!to.join("usr/lib/modules/7").exists());
    }

    #[test]
    fn what_is_left_out() {
        assert!(is_left_out(Path::new("./boot/Image")));
        assert!(is_left_out(Path::new("usr/lib/firmware/x/y")));
        assert!(!is_left_out(Path::new("./usr/lib/firmware/")));
        assert!(!is_left_out(Path::new("./usr/lib/firmwares/x")));
        assert!(!is_left_out(Path::new("./")));
    }
}
