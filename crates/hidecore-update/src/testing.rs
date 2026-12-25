//! An app that is a folder with a `version` in it, and releases of it on a
//! server of this machine. Its packages are folders in one file.

use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

use crate::{Platform, Updater, Version};

const SUFFIX: &str = "-test.pkg";

/// Writes down what is asked of it, and fails where it is told to.
#[derive(Clone, Default)]
pub struct Fake {
    pub done: Arc<Mutex<Vec<String>>>,
    pub fails: Arc<Mutex<Option<&'static str>>>,
    pub obstacle: Arc<Mutex<Option<String>>>,
    pub tells_its_end: bool,
}

impl Fake {
    fn does(&self, what: &'static str, app: &Path) -> io::Result<()> {
        let version = fs::read_to_string(app.join("version")).unwrap_or_default();
        self.done.lock().unwrap().push(format!("{what} {version}"));
        if *self.fails.lock().unwrap() == Some(what) {
            return Err(io::Error::other(format!("could not {what}")));
        }
        Ok(())
    }
}

impl Platform for Fake {
    fn package(&self) -> &str {
        SUFFIX
    }

    fn obstacle(&self, _: &Path) -> Option<String> {
        self.obstacle.lock().unwrap().clone()
    }

    fn unpack(&self, package: &Path, new: &Path) -> io::Result<()> {
        fs::create_dir(new)?;
        let version = fs::read_to_string(package)?;
        fs::write(
            new.join("version"),
            version.lines().next().unwrap_or_default(),
        )?;
        self.does("unpack", new)
    }

    fn check(&self, _: &Path, new: &Path, version: &Version) -> io::Result<()> {
        self.does("check", new)?;
        let found = fs::read_to_string(new.join("version"))?;
        if found != version.to_string() {
            return Err(io::Error::other(format!("it is {found}")));
        }
        Ok(())
    }

    fn settings(&self) -> io::Result<()> {
        if *self.fails.lock().unwrap() == Some("settings") {
            return Err(io::Error::other("config.toml, line 2"));
        }
        Ok(())
    }

    fn tells_its_end(&self) -> bool {
        self.tells_its_end
    }

    fn stop(&self, app: &Path) -> io::Result<()> {
        self.does("stop", app)
    }

    fn start(&self, app: &Path) -> io::Result<()> {
        self.does("start", app)
    }

    fn open(&self, app: &Path) -> io::Result<()> {
        self.does("open", app)
    }
}

#[derive(Default)]
struct Answers {
    /// To each path: a status and a body.
    all: Mutex<HashMap<String, (u16, Vec<u8>)>>,
    /// How many bytes of a body come before the line is cut.
    cut: Mutex<Option<usize>>,
    /// The first byte that was asked for, each time.
    asked: Mutex<Vec<usize>>,
}

/// A server with one release, whose parts can be made wrong.
pub struct Server {
    pub address: String,
    answers: Arc<Answers>,
}

impl Server {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let answers: Arc<Answers> = Arc::default();
        let shared = answers.clone();
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let answers = shared.clone();
                std::thread::spawn(move || {
                    let _ = answer(client, &answers);
                });
            }
        });
        Self { address, answers }
    }

    pub fn feed(&self) -> String {
        format!("{}/latest", self.address)
    }

    pub fn serve(&self, path: &str, status: u16, body: Vec<u8>) {
        let mut answers = self.answers.all.lock().unwrap();
        answers.insert(path.to_owned(), (status, body));
    }

    /// Cuts the line each time that so many bytes went over it.
    pub fn cut_after(&self, bytes: usize) {
        *self.answers.cut.lock().unwrap() = Some(bytes);
    }

    /// From which byte on it was asked for something, each time.
    pub fn asked(&self) -> Vec<usize> {
        self.answers.asked.lock().unwrap().clone()
    }

    /// Publishes a version whose package has some `weight`.
    pub fn publish(&self, version: &str, weight: usize) {
        let mut package = format!("{version}\n").into_bytes();
        package.resize(package.len() + weight, b'.');
        let hash: String = Sha256::digest(&package)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let release = format!(
            r#"{{"tag_name": "v{version}", "html_url": "{0}/page", "assets": [{{
                "name": "hideCore-{version}{SUFFIX}", "browser_download_url": "{0}/package",
                "size": {1}, "digest": "sha256:{hash}"}}]}}"#,
            self.address,
            package.len()
        );
        self.serve("/package", 200, package);
        self.serve("/latest", 200, release.into_bytes());
    }
}

fn answer(mut client: TcpStream, answers: &Answers) -> io::Result<()> {
    let mut lines = BufReader::new(client.try_clone()?).lines();
    let request = lines.next().unwrap_or_else(|| Ok(String::new()))?;
    let mut from = None;
    while let Some(line) = lines.next().transpose()?.filter(|line| !line.is_empty()) {
        let line = line.to_ascii_lowercase();
        if let Some(range) = line.strip_prefix("range: bytes=") {
            from = range.trim_end_matches('-').parse::<usize>().ok();
        }
    }
    let path = request.split(' ').nth(1).unwrap_or_default();
    let found = answers.all.lock().unwrap().get(path).cloned();
    let (mut status, mut body) = found.unwrap_or((404, Vec::new()));
    answers.asked.lock().unwrap().push(from.unwrap_or(0));
    let mut range = String::new();
    if let Some(from) = from.filter(|from| status == 200 && *from < body.len()) {
        status = 206;
        range = format!(
            "Content-Range: bytes {from}-{}/{}\r\n",
            body.len() - 1,
            body.len()
        );
        body.drain(..from);
    }
    write!(
        client,
        "HTTP/1.1 {status} x\r\nContent-Length: {}\r\n{range}Connection: close\r\n\r\n",
        body.len()
    )?;
    let cut = answers.cut.lock().unwrap().unwrap_or(usize::MAX);
    client.write_all(&body[..body.len().min(cut)])
}

/// An app of version `current` in `folder`, and what updates it.
pub fn updater(folder: &Path, current: &str, feed: String, platform: &Fake) -> Updater {
    let app: PathBuf = folder.join("hideCore.app");
    if !app.exists() {
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("version"), current).unwrap();
    }
    Updater::new(
        Box::new(platform.clone()),
        app,
        Version::parse(current).unwrap(),
        feed,
        folder.join("download"),
    )
}
