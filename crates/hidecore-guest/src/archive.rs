//! A system that comes as one archive with a signature, not as a container
//! image (ADR 0023, 2): fetched, checked, and only then unpacked.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path};
use std::time::Duration;

use flate2::read::GzDecoder;
use sha2::{Digest, Sha512};
use ureq::Agent;
use ureq::http::{StatusCode, header};

use crate::signed::{self, Signed};

/// How often in a row a download may break without a byte more.
const TRIES: u32 = 5;

/// The longest a server may say nothing.
const SILENCE: Duration = Duration::from_secs(30);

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
    let agent: Agent = Agent::config_builder()
        .timeout_connect(Some(SILENCE))
        .timeout_recv_response(Some(SILENCE))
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
    loop {
        let before = fetching.have;
        match fetching.go_on(&agent, url, &mut file, on, stop) {
            Ok(()) => break,
            Err(error) if stop() => return Err(error),
            Err(error) => {
                tries = if fetching.have > before { 1 } else { tries + 1 };
                if tries >= TRIES || error.kind() == io::ErrorKind::StorageFull {
                    return Err(error);
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
    let mut signature = Vec::new();
    agent
        .get(format!("{url}.sig"))
        .call()
        .map_err(io::Error::other)?
        .into_body()
        .into_reader()
        .take(LONGEST_SIGNATURE)
        .read_to_end(&mut signature)?;

    // As it is on the disk now, not as it went by.
    file.seek(SeekFrom::Start(0))?;
    let mut hash = Sha512::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        if stop() {
            return Err(io::Error::other("given up"));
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

/// A download that may break and go on.
#[derive(Default)]
struct Fetching {
    have: u64,
    all: u64,
    /// By which the server knows that it is still the same file.
    version: Option<String>,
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
        let mut request = agent.get(url);
        if let Some(version) = self.version.as_ref().filter(|_| self.have > 0) {
            request = request
                .header(header::RANGE, format!("bytes={}-", self.have))
                .header(header::IF_RANGE, version);
        }
        let answer = request.call().map_err(io::Error::other)?;
        let said = |name| answer.headers().get(name)?.to_str().ok().map(str::to_owned);
        if answer.status() != StatusCode::PARTIAL_CONTENT {
            // From the start: the first time, or because it is another by now.
            self.have = 0;
            self.version = said(header::LAST_MODIFIED);
            let len = said(header::CONTENT_LENGTH).and_then(|len| len.parse().ok());
            self.all = len.ok_or_else(|| io::Error::other("the server does not say how long"))?;
            file.set_len(0)?;
        }
        file.seek(SeekFrom::Start(self.have))?;
        let mut body = answer.into_body().into_reader();
        let mut buffer = vec![0; 1 << 17];
        while self.have < self.all {
            if stop() {
                return Err(io::Error::other("given up"));
            }
            let read = body.read(&mut buffer)?;
            if read == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            file.write_all(&buffer[..read])?;
            self.have += read as u64;
            on(self.have, self.all);
        }
        if self.have > self.all {
            return Err(io::Error::other("the server sent more than it said"));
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
            return Err(io::Error::other("given up"));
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

    /// A server that breaks off after a few bytes, and goes on where it is
    /// asked to.
    fn serve(file: &'static [u8]) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let _ = answer(client.unwrap(), file);
            }
        });
        format!("http://{address}/file")
    }

    fn answer(mut client: TcpStream, file: &[u8]) -> io::Result<()> {
        let mut lines = BufReader::new(client.try_clone()?).lines();
        let first = lines.next().unwrap()?;
        let mut from = 0;
        for line in lines {
            let line = line?.to_lowercase();
            if line.is_empty() {
                break;
            }
            if let Some(range) = line.strip_prefix("range: bytes=") {
                from = range.trim_end_matches('-').parse().unwrap();
            }
        }
        let body = if first.contains(".sig ") {
            SIGNATURE
        } else {
            &file[from..]
        };
        let status = if from > 0 {
            "206 Partial Content"
        } else {
            "200 OK"
        };
        write!(
            client,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\
             Last-Modified: Wed, 05 Aug 2026 12:41:36 GMT\r\nConnection: close\r\n\r\n",
            body.len()
        )?;
        let piece = if first.contains(".sig ") { 4096 } else { 6 };
        client.write_all(&body[..body.len().min(piece)])
    }

    fn fetched(file: &'static [u8], not_before: u32) -> Result<Vec<u8>, String> {
        let folder = tempfile::tempdir().unwrap();
        let to = folder.path().join("file");
        let mut last = (0, 0);
        fetch(
            &serve(file),
            KEY,
            not_before,
            &to,
            &mut |have, all| last = (have, all),
            &|| false,
        )
        .map_err(|error| error.to_string())?;
        assert_eq!(last, (file.len() as u64, file.len() as u64));
        Ok(fs::read(to).unwrap())
    }

    #[test]
    fn goes_on_where_it_broke_off_and_checks() {
        assert_eq!(fetched(FILE, 0).unwrap(), FILE);
        let changed = fetched(b"what was SIGNED\n", 0).unwrap_err();
        assert!(changed.contains("another file"), "{changed}");
        let old = fetched(FILE, u32::MAX).unwrap_err();
        assert!(old.contains("older"), "{old}");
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
