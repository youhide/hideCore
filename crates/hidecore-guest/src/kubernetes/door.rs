//! Docker's socket as Kubernetes has it (ADR 0038, 4). All goes through as it is, except for
//! three things: an image that was built here is not looked for in a registry, a folder of
//! the computer's that is not shared is refused with the reason, and the questions that
//! kubelet asks three times a second are answered from memory until Docker tells of an event.

use std::collections::HashMap;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bollard::Docker;
use bollard::query_parameters::EventsOptions;
use futures_util::StreamExt;
use hidecore_guest::places::Engine;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

/// The most that is read of a request before it is passed on.
const LONGEST_HEAD: usize = 64 << 10;
const LONGEST_BODY: usize = 16 << 20;

/// The most answers that are remembered.
const MOST: usize = 512;

pub struct Door {
    docker: PathBuf,
    engine: Engine,
    /// The folders below which everything is the computer's, whether the engine has it or not.
    places: Vec<String>,
    /// Where it is written down which images Kubernetes brought for itself.
    brought: PathBuf,
    memory: Mutex<Memory>,
}

#[derive(Default)]
struct Memory {
    answers: HashMap<String, Arc<[u8]>>,
    /// Docker's events are heard: without them nothing is remembered.
    heard: bool,
    /// Grows with whatever changes. An answer that was asked for before is not remembered.
    turn: u64,
}

impl Memory {
    fn forget(&mut self) {
        self.turn += 1;
        self.answers.clear();
    }
}

/// What is known of a request before it goes anywhere.
struct Request {
    /// As it came, with the empty line.
    head: Vec<u8>,
    method: String,
    /// Without the version of Docker's API.
    path: String,
    query: String,
    length: usize,
    chunked: bool,
    upgrade: bool,
}

impl Request {
    fn parse(head: Vec<u8>) -> Option<Self> {
        let text = std::str::from_utf8(&head).ok()?;
        let mut lines = text.split("\r\n");
        let mut first = lines.next()?.split(' ');
        let (method, target) = (first.next()?.to_owned(), first.next()?);
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let mut path = path;
        if let Some(rest) = path.strip_prefix("/v")
            && let Some((version, _)) = rest.split_once('/')
            && version
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte == b'.')
        {
            path = &rest[version.len()..];
        }
        let (path, query) = (path.to_owned(), query.to_owned());
        let (mut length, mut chunked, mut upgrade) = (0, false, false);
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.parse().ok()?,
                "transfer-encoding" => chunked = true,
                "upgrade" => upgrade = true,
                _ => {}
            }
        }
        Some(Self {
            head,
            method,
            path,
            query,
            length,
            chunked,
            upgrade,
        })
    }

    /// One that is asked over and over, and whose answer Docker's events tell the end of.
    fn is_remembered(&self) -> bool {
        self.method == "GET"
            && (self.path == "/containers/json"
                || self.path == "/images/json"
                || (self.path.starts_with("/images/") && self.path.ends_with("/json")))
    }

    fn changes(&self) -> bool {
        // A probe in a pod runs a program all the time, and nothing that is remembered says so.
        let of_a_program = self.path.starts_with("/exec/") || self.path.ends_with("/exec");
        !matches!(&*self.method, "GET" | "HEAD") && !of_a_program
    }

    fn argument(&self, name: &str) -> Option<String> {
        self.query.split('&').find_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            (key == name).then(|| decoded(value))
        })
    }

    /// The request for a connection that ends with the answer.
    fn alone(&self) -> Vec<u8> {
        if self.upgrade {
            return self.head.clone();
        }
        let text = String::from_utf8_lossy(&self.head);
        let kept = text.split("\r\n").filter(|line| {
            let name = line.split(':').next().unwrap_or_default();
            !line.is_empty() && !name.eq_ignore_ascii_case("connection")
        });
        let mut head: String = kept.flat_map(|line| [line, "\r\n"]).collect();
        head.push_str("Connection: close\r\n\r\n");
        head.into_bytes()
    }
}

/// A value of a query.
fn decoded(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        let code = after
            .get(..2)
            .and_then(|code| std::str::from_utf8(code).ok());
        match (
            byte,
            code.and_then(|code| u8::from_str_radix(code, 16).ok()),
        ) {
            (b'%', Some(meant)) => {
                bytes.push(meant);
                rest = &after[2..];
            }
            _ => {
                bytes.push(if byte == b'+' { b' ' } else { byte });
                rest = after;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Listens at `socket` until what it returns is aborted.
pub fn open(
    socket: &Path,
    docker: PathBuf,
    engine: Engine,
    places: Vec<String>,
    brought: PathBuf,
) -> io::Result<tokio::task::JoinSet<()>> {
    match std::fs::remove_file(socket) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = UnixListener::bind(socket)?;
    std::fs::set_permissions(socket, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    let door = Arc::new(Door {
        docker,
        engine,
        places,
        brought,
        memory: Mutex::default(),
    });
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn({
        let door = door.clone();
        async move {
            loop {
                if let Err(error) = door.hear().await {
                    log!("kubernetes: Docker's events: {error}");
                }
                {
                    let mut memory = door.memory.lock().expect("never poisoned");
                    memory.heard = false;
                    memory.forget();
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    });
    tasks.spawn(async move {
        loop {
            let client = match listener.accept().await {
                Ok((client, _)) => client,
                Err(error) => {
                    log!("kubernetes: {error}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let door = door.clone();
            tokio::spawn(async move {
                // Whoever left in the middle of something is no news.
                let _ = door.serve(client).await;
            });
        }
    });
    Ok(tasks)
}

impl Door {
    /// Follows Docker's events for as long as they come.
    async fn hear(&self) -> io::Result<()> {
        let socket = self.docker.to_string_lossy();
        let docker = Docker::connect_with_unix(&socket, 30, bollard::API_DEFAULT_VERSION)
            .map_err(io::Error::other)?;
        docker.ping().await.map_err(io::Error::other)?;
        let kinds = ["container", "image"].map(str::to_owned).to_vec();
        let mut events = docker.events(Some(EventsOptions {
            filters: Some(HashMap::from([("type".to_owned(), kinds)])),
            ..EventsOptions::default()
        }));
        // The stream begins when it is first looked at: until then nothing is remembered.
        let first = events.next();
        tokio::pin!(first);
        let mut next = loop {
            tokio::select! {
                event = &mut first => break event,
                () = tokio::time::sleep(Duration::from_millis(200)) => {
                    let mut memory = self.memory.lock().expect("never poisoned");
                    if !memory.heard {
                        memory.heard = true;
                        memory.forget();
                    }
                }
            }
        };
        while let Some(event) = next {
            let event = event.map_err(io::Error::other)?;
            let action = event.action.unwrap_or_default();
            // Programs in containers begin and end all the time, and change neither.
            if !action.starts_with("exec_") {
                self.memory.lock().expect("never poisoned").forget();
            }
            next = events.next().await;
        }
        Err(io::Error::other("they ended"))
    }

    async fn serve(&self, mut client: UnixStream) -> io::Result<()> {
        let mut read = Vec::new();
        loop {
            let Some(end) = head(&mut client, &mut read).await? else {
                return Ok(());
            };
            let rest = read.split_off(end);
            let Some(request) = Request::parse(std::mem::replace(&mut read, rest)) else {
                return answer(
                    &mut client,
                    "400 Bad Request",
                    &json!({"message": "no request"}),
                )
                .await;
            };
            let body_is_known = !request.chunked && !request.upgrade;
            if request.is_remembered() && request.length == 0 && body_is_known {
                let answer = self.remembered(&request).await?;
                client.write_all(&answer).await?;
                continue;
            }
            let looked_at = request.method == "POST"
                && (request.path == "/images/create" || request.path == "/containers/create");
            if looked_at && body_is_known && request.length <= LONGEST_BODY {
                while read.len() < request.length {
                    if client.read_buf(&mut read).await? == 0 {
                        return Ok(());
                    }
                }
                if let Some(built) = self.built_here(&request).await {
                    read.drain(..request.length);
                    let status = json!({"status": format!("{built} was built here")});
                    answer(&mut client, "200 OK", &status).await?;
                    continue;
                }
                if let Err(error) = self.note_what_it_brings(&request).await {
                    log!("kubernetes: which images it brought: {error}");
                }
                if let Some(why) = self.refused(&request, &read[..request.length]) {
                    read.drain(..request.length);
                    let message = json!({"message": format!("hideCore: {why}")});
                    answer(&mut client, "403 Forbidden", &message).await?;
                    continue;
                }
            }
            return self.pass(client, &request, &read).await;
        }
    }

    /// Hands the connection over to Docker, with what was read of it.
    async fn pass(&self, mut client: UnixStream, request: &Request, read: &[u8]) -> io::Result<()> {
        let mut docker = UnixStream::connect(&self.docker).await?;
        docker.write_all(&request.alone()).await?;
        docker.write_all(read).await?;
        if request.changes() {
            // It is done once Docker says so, and who asked may look at once. The rest of the
            // body may still be on its way.
            let mut begun = vec![0; 4096];
            let mut more = vec![0; 16 << 10];
            loop {
                tokio::select! {
                    read = docker.read(&mut begun) => {
                        let read = read?;
                        self.memory.lock().expect("never poisoned").forget();
                        client.write_all(&begun[..read]).await?;
                        if read == 0 {
                            return Ok(());
                        }
                        break;
                    }
                    read = client.read(&mut more) => {
                        let read = read?;
                        if read == 0 {
                            return Ok(());
                        }
                        docker.write_all(&more[..read]).await?;
                    }
                }
            }
        }
        tokio::io::copy_bidirectional(&mut client, &mut docker).await?;
        Ok(())
    }

    async fn remembered(&self, request: &Request) -> io::Result<Arc<[u8]>> {
        let asked = format!("{}?{}", request.path, request.query);
        let turn = {
            let memory = self.memory.lock().expect("never poisoned");
            if let Some(answer) = memory.answers.get(&asked) {
                return Ok(answer.clone());
            }
            memory.turn
        };
        let (status, body) = self.ask(&asked).await?;
        let answer: Arc<[u8]> = answered(&status, &body).into();
        let mut memory = self.memory.lock().expect("never poisoned");
        if memory.heard && memory.turn == turn {
            if memory.answers.len() >= MOST {
                memory.answers.clear();
            }
            memory.answers.insert(asked, answer.clone());
        }
        Ok(answer)
    }

    /// Asks Docker something of our own. What it says comes whole: with HTTP/1.0 there are no
    /// pieces.
    async fn ask(&self, target: &str) -> io::Result<(String, Vec<u8>)> {
        let mut docker = UnixStream::connect(&self.docker).await?;
        let request = format!("GET {target} HTTP/1.0\r\nHost: docker\r\n\r\n");
        docker.write_all(request.as_bytes()).await?;
        let mut said = Vec::new();
        docker.read_to_end(&mut said).await?;
        let end = head_ends(&said).ok_or_else(|| io::Error::other("Docker broke off"))?;
        let head = String::from_utf8_lossy(&said[..end]);
        let first = head.lines().next().unwrap_or_default();
        let status = first.split_once(' ').map(|(_, status)| status.to_owned());
        let status = status.ok_or_else(|| io::Error::other("Docker gave no answer"))?;
        let promised = head.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            let is_length = name.eq_ignore_ascii_case("content-length");
            is_length.then(|| value.trim().parse::<usize>().ok())?
        });
        let body = said.split_off(end);
        if promised.is_some_and(|promised| promised != body.len()) {
            return Err(io::Error::other("Docker broke off"));
        }
        Ok((status, body))
    }

    /// The image that is to be pulled, if it is here and did not come from where its name
    /// says. What cannot be told is pulled.
    async fn built_here(&self, request: &Request) -> Option<String> {
        let reference = pulled(request)?;
        let (status, image) = self.ask(&format!("/images/{reference}/json")).await.ok()?;
        if !status.starts_with("200") {
            return None;
        }
        let image: Value = serde_json::from_slice(&image).ok()?;
        let pulled = image["Identity"]["Pull"].as_array();
        let repository = repository(&reference);
        let mut pulled = pulled.into_iter().flatten();
        let from_there = pulled.any(|pull| pull["Repository"] == repository.as_str());
        (!from_there).then_some(reference)
    }

    /// Writes down an image that is pulled for Kubernetes itself and was not here before: it
    /// goes when the cluster does.
    async fn note_what_it_brings(&self, request: &Request) -> io::Result<()> {
        let Some(image) = pulled(request).filter(|image| is_its_own(image)) else {
            return Ok(());
        };
        let (status, _) = self.ask(&format!("/images/{image}/json")).await?;
        let noted = std::fs::read_to_string(&self.brought).unwrap_or_default();
        if !status.starts_with("404") || noted.lines().any(|line| line == image) {
            return Ok(());
        }
        std::fs::write(&self.brought, format!("{noted}{image}\n"))
    }

    /// Why a container is not to be made: it wants a folder of the computer's that is not
    /// shared. Docker would make an empty one in the engine, and kubelet has if it was told to
    /// (`DirectoryOrCreate`). In a shared folder what they make is the user's.
    fn refused(&self, request: &Request, body: &[u8]) -> Option<String> {
        if request.path != "/containers/create" {
            return None;
        }
        let container: Value = serde_json::from_slice(body).ok()?;
        let host = &container["HostConfig"];
        let binds = host["Binds"].as_array().into_iter().flatten();
        let binds = binds.filter_map(|bind| bind.as_str()?.split(':').next());
        let mounts = host["Mounts"].as_array().into_iter().flatten();
        let mounts = mounts.filter(|mount| mount["Type"] == "bind");
        let mounts = mounts.filter_map(|mount| mount["Source"].as_str());
        binds.chain(mounts).find_map(|folder| {
            let (path, place) = (Path::new(folder), place_of(folder, &self.places)?);
            if !self.engine.is_its_own(path) {
                return None;
            }
            // Or `docker run -v` would find it, and start with nothing in it.
            self.engine.remove_empty(path, place);
            Some(format!(
                "{folder} is not there for containers. If it is on this computer, share it or a \
                 folder that it is in: Settings, Shared folders. Then start hideCore again"
            ))
        })
    }
}

/// The image that is to be pulled, by a name that can go into a request of ours.
fn pulled(request: &Request) -> Option<String> {
    if request.path != "/images/create" {
        return None;
    }
    let name = request.argument("fromImage")?;
    let tag = request.argument("tag").unwrap_or_default();
    if name.contains('@') || tag.starts_with("sha256:") {
        return None;
    }
    let reference = if tag.is_empty() {
        name
    } else {
        format!("{name}:{tag}")
    };
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"./:_-[]".contains(&byte);
    reference.bytes().all(plain).then_some(reference)
}

/// Whether an image is one of those that k3s has for the pods it makes itself. All of them are
/// its publisher's.
fn is_its_own(image: &str) -> bool {
    repository(image).starts_with("docker.io/rancher/")
}

/// The one of `places` that a folder is, or is in.
fn place_of<'a>(folder: &str, places: &'a [String]) -> Option<&'a Path> {
    let folder = Path::new(folder);
    let is_plain = |part| matches!(part, Component::RootDir | Component::Normal(_));
    let mut places = places.iter().map(Path::new);
    let place = places.find(|place| folder.starts_with(place))?;
    folder.components().all(is_plain).then_some(place)
}

/// The whole name of an image's repository, as Docker writes down where it pulled from.
fn repository(reference: &str) -> String {
    let (first, rest) = reference.split_once('/').unwrap_or(("", reference));
    let last = rest.rsplit('/').next().unwrap_or(rest);
    let tag = last.split_once(':').map_or(0, |(_, tag)| tag.len() + 1);
    let name = &reference[..reference.len() - tag];
    let is_a_host = first.contains(['.', ':']) || first == "localhost";
    match (is_a_host, first) {
        (true, _) => name.to_owned(),
        (_, "") => format!("docker.io/library/{name}"),
        _ => format!("docker.io/{name}"),
    }
}

/// Reads until a request's head is whole, and says where it ends. `None`: they left.
async fn head(client: &mut UnixStream, read: &mut Vec<u8>) -> io::Result<Option<usize>> {
    loop {
        if let Some(end) = head_ends(read) {
            return Ok(Some(end));
        }
        if read.len() > LONGEST_HEAD {
            return Err(io::Error::other("a request with too much before its body"));
        }
        if client.read_buf(read).await? == 0 {
            return Ok(None);
        }
    }
}

fn head_ends(bytes: &[u8]) -> Option<usize> {
    let end = bytes.windows(4).position(|four| four == b"\r\n\r\n")?;
    Some(end + 4)
}

async fn answer(client: &mut UnixStream, status: &str, value: &Value) -> io::Result<()> {
    let body = format!("{value}\r\n");
    client.write_all(&answered(status, body.as_bytes())).await
}

fn answered(status: &str, body: &[u8]) -> Vec<u8> {
    let mut answer = format!(
        "HTTP/1.1 {status}\r\nApi-Version: {}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\n\r\n",
        bollard::API_DEFAULT_VERSION,
        body.len()
    )
    .into_bytes();
    answer.extend_from_slice(body);
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(text: &str) -> Request {
        Request::parse(text.as_bytes().to_vec()).unwrap()
    }

    #[test]
    fn what_a_request_says() {
        let list = request("GET /v1.51/containers/json?all=1 HTTP/1.1\r\nHost: docker\r\n\r\n");
        assert_eq!((&*list.path, &*list.query), ("/containers/json", "all=1"));
        assert!(list.is_remembered() && !list.changes());
        assert!(request("GET /images/a/b:1/json HTTP/1.1\r\n\r\n").is_remembered());
        assert!(!request("GET /containers/1/json HTTP/1.1\r\n\r\n").is_remembered());
        assert!(!request("POST /exec/1/start HTTP/1.1\r\n\r\n").changes());
        assert!(!request("POST /containers/1/exec HTTP/1.1\r\n\r\n").changes());
        let made = request(
            "POST /images/create?fromImage=docker.io%2Flibrary%2Fa&tag=1+2 HTTP/1.1\r\n\
             content-length: 3\r\nConnection: keep-alive\r\n\r\n",
        );
        assert!(made.changes());
        assert_eq!(made.length, 3);
        assert_eq!(made.argument("fromImage").unwrap(), "docker.io/library/a");
        assert_eq!(made.argument("tag").unwrap(), "1 2");
        let alone = String::from_utf8(made.alone()).unwrap();
        assert!(alone.ends_with("content-length: 3\r\nConnection: close\r\n\r\n"));
        assert!(!alone.contains("keep-alive"));
        let attach =
            "POST /containers/1/attach HTTP/1.1\r\nUpgrade: tcp\r\nConnection: Upgrade\r\n\r\n";
        assert_eq!(request(attach).alone(), attach.as_bytes());
    }

    #[test]
    fn where_an_image_s_name_leads() {
        for (name, whole) in [
            ("app", "docker.io/library/app"),
            ("app:2", "docker.io/library/app"),
            ("me/app:2", "docker.io/me/app"),
            ("ghcr.io/me/app:2", "ghcr.io/me/app"),
            ("localhost:5000/app", "localhost:5000/app"),
            ("localhost:5000/app:1", "localhost:5000/app"),
            ("docker.io/library/app:1", "docker.io/library/app"),
        ] {
            assert_eq!(repository(name), whole);
        }
    }

    #[test]
    fn which_images_are_its_own() {
        let pull = |name: &str| {
            let head = format!("POST /v1.51/images/create?fromImage={name} HTTP/1.1\r\n\r\n");
            pulled(&request(&head)).filter(|image| is_its_own(image))
        };
        let coredns = "rancher/mirrored-coredns-coredns:1.14.0";
        let asked = "docker.io%2Francher%2Fmirrored-coredns-coredns&tag=1.14.0";
        assert_eq!(pull(asked).unwrap(), format!("docker.io/{coredns}"));
        assert_eq!(pull(coredns).unwrap(), coredns);
        assert_eq!(pull("nginx&tag=1"), None);
        assert_eq!(pull("ghcr.io/rancher/x&tag=1"), None);
    }

    #[test]
    fn whose_a_folder_is() {
        let places = ["/Users".to_owned(), "/home/".to_owned()];
        let place = |folder| place_of(folder, &places).and_then(Path::to_str);
        assert_eq!(place("/Users/me/code"), Some("/Users"));
        assert_eq!(place("/home/me"), Some("/home/"));
        assert_eq!(place("/Users2"), None);
        assert_eq!(place("/var/lib/kubelet/pods/1"), None);
        assert_eq!(place("/Users/../etc"), None);
    }

    /// A Docker that answers one request per connection, and counts.
    async fn docker(
        socket: &Path,
        answer: impl Fn(&str) -> String + Send + 'static,
    ) -> Arc<Mutex<Vec<String>>> {
        let listener = UnixListener::bind(socket).unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        tokio::spawn({
            let asked = asked.clone();
            async move {
                loop {
                    let (mut client, _) = listener.accept().await.unwrap();
                    let mut read = Vec::new();
                    let Some(end) = head(&mut client, &mut read).await.unwrap() else {
                        continue;
                    };
                    let text = String::from_utf8_lossy(&read[..end]).into_owned();
                    let first = text.lines().next().unwrap().to_owned();
                    let answer = answer(&first);
                    asked.lock().unwrap().push(first);
                    client.write_all(answer.as_bytes()).await.unwrap();
                }
            }
        });
        asked
    }

    fn door(folder: &Path, places: &[&str]) -> Arc<Door> {
        std::fs::create_dir_all(folder.join("root/Users/me")).unwrap();
        door_of(folder, &folder.join("root"), places)
    }

    /// With an engine whose system is at `root`.
    fn door_of(folder: &Path, root: &Path, places: &[&str]) -> Arc<Door> {
        let root = std::fs::File::open(root).unwrap();
        Arc::new(Door {
            docker: folder.join("docker"),
            engine: Engine {
                docker: folder.join("docker"),
                containerd: folder.join("none"),
                root: root.into(),
                here: Path::to_path_buf,
                system: folder.into(),
                filling: folder.into(),
                snapshots: folder.into(),
            },
            places: places.iter().map(|place| (*place).to_owned()).collect(),
            brought: folder.join("brought"),
            memory: Mutex::default(),
        })
    }

    async fn say(door: &Arc<Door>, requests: &str, answers: usize) -> String {
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        let door = door.clone();
        tokio::spawn(async move { door.serve(theirs).await });
        ours.write_all(requests.as_bytes()).await.unwrap();
        let mut said = Vec::new();
        let count = |said: &[u8]| String::from_utf8_lossy(said).matches("HTTP/1.").count();
        while count(&said) < answers || !said.ends_with(b"\n") {
            if ours.read_buf(&mut said).await.unwrap() == 0 {
                break;
            }
        }
        String::from_utf8(said).unwrap()
    }

    #[tokio::test]
    async fn the_same_question_is_asked_once_until_something_changes() {
        let folder = tempfile::tempdir().unwrap();
        let asked = docker(&folder.path().join("docker"), |_| {
            "HTTP/1.0 200 OK\r\nContent-Length: 3\r\n\r\n[]\n".into()
        })
        .await;
        let door = door(folder.path(), &[]);
        let list = "GET /v1.51/containers/json HTTP/1.1\r\n\r\n";
        let count = || asked.lock().unwrap().len();
        say(&door, list, 1).await;
        say(&door, list, 1).await;
        assert_eq!(count(), 2, "nobody would tell of a change");
        door.memory.lock().unwrap().heard = true;
        let said = say(&door, &list.repeat(3), 3).await;
        assert_eq!(
            said.matches("Content-Length: 3\r\n\r\n[]\n").count(),
            3,
            "{said}"
        );
        assert_eq!(count(), 3);
        say(&door, "DELETE /containers/1 HTTP/1.1\r\n\r\n", 1).await;
        say(&door, list, 1).await;
        assert_eq!(count(), 5, "it was a change of our own");
        say(&door, "POST /exec/1/start HTTP/1.1\r\n\r\n", 1).await;
        say(&door, list, 1).await;
        assert_eq!(count(), 6);
    }

    #[tokio::test]
    async fn an_image_that_was_built_here_is_not_looked_for() {
        let folder = tempfile::tempdir().unwrap();
        let asked = docker(&folder.path().join("docker"), |request| {
            let body = if request.contains("/images/built:1/json") {
                r#"{"Identity":{"Build":[{}]}}"#
            } else if request.contains("/images/pulled:1/json") {
                r#"{"Identity":{"Pull":[{"Repository":"docker.io/library/pulled"}]}}"#
            } else if request.contains("/json") {
                return "HTTP/1.0 404 Not Found\r\n\r\n{}".into();
            } else {
                "{\"status\":\"pulling\"}\n"
            };
            format!("HTTP/1.0 200 OK\r\n\r\n{body}")
        })
        .await;
        let door = door(folder.path(), &[]);
        let pull = |name: &str| {
            format!("POST /v1.51/images/create?fromImage={name}&tag=1 HTTP/1.1\r\n\r\n")
        };
        let said = say(&door, &pull("built"), 1).await;
        assert!(said.contains("built:1 was built here"), "{said}");
        for name in ["pulled", "none"] {
            let said = say(&door, &pull(name), 1).await;
            assert!(said.contains("pulling"), "{said}");
        }
        let pulls = asked
            .lock()
            .unwrap()
            .iter()
            .filter(|one| one.contains("create"))
            .count();
        assert_eq!(pulls, 2);
    }

    #[tokio::test]
    async fn a_folder_that_is_not_shared_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        docker(&folder.path().join("docker"), |_| {
            "HTTP/1.0 201 Created\r\n\r\n{}\n".into()
        })
        .await;
        // What is mounted in the engine is a shared folder: here, those that Linux has.
        let shared = door_of(folder.path(), Path::new("/"), &["/proc"]);
        let door = door(folder.path(), &["/Users"]);
        let make = |config: Value| {
            let body = json!({ "HostConfig": config }).to_string();
            format!(
                "POST /containers/create HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
        };
        for (config, refused) in [
            (json!({"Binds": ["/Users/me/other:/x:ro"]}), true),
            (
                json!({"Mounts": [{"Type": "bind", "Source": "/Users/you"}]}),
                true,
            ),
            (json!({"Binds": ["/data:/x"]}), false),
            (
                json!({"Mounts": [{"Type": "volume", "Source": "/Users/you"}]}),
                false,
            ),
        ] {
            let said = say(&door, &make(config.clone()), 1).await;
            assert_eq!(said.contains("403 Forbidden"), refused, "{config}: {said}");
            assert_eq!(said.contains("Settings, Shared folders"), refused);
        }
        // Kubelet had made it, in the engine.
        let users = folder.path().join("root/Users");
        std::fs::create_dir_all(users.join("me/made/by/it")).unwrap();
        std::fs::write(users.join("me/kept"), "it has something").unwrap();
        let said = say(
            &door,
            &make(json!({"Binds": ["/Users/me/made/by/it:/x"]})),
            1,
        )
        .await;
        assert!(said.contains("Settings, Shared folders"), "{said}");
        assert!(!users.join("me/made").exists() && users.join("me/kept").exists());
        // Docker makes one that is not there yet, in a shared folder.
        for there in ["/proc/self", "/proc/none/yet"] {
            let binds = json!({"Binds": [format!("{there}:/x")]});
            let said = say(&shared, &make(binds), 1).await;
            assert!(said.contains("201 Created"), "{there}: {said}");
        }
    }
}
