//! The names under `hidecore.localhost` (ADR 0021): one listener for all of
//! them on the loopback, which leads each connection to its container by the
//! `Host` of its first request, and only passes bytes from there.
//!
//! It shares its port with a container that publishes the same one: what is
//! not for a name goes there.

use std::future::poll_fn;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use hidecore_core::domains::{self, Route, SUFFIX, Site, address};
use hidecore_core::guest::{AgentMessage, Exposure, STREAM_PORT, StreamTarget};
use hidecore_core::model::EngineState;
use hidecore_core::protocol::{FrameDecoder, encode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::{Instant, timeout, timeout_at};

use crate::engine::{Backend, Engine};
use crate::ports;

/// When 80 cannot be had.
const FALLBACK: u16 = 7080;

/// How long a client may say nothing before it is taken for one that waits
/// for the server to speak first, when there is a server to pass it to.
const SILENCE: Duration = Duration::from_millis(300);
/// The same, with nobody to pass it to.
const PATIENCE: Duration = Duration::from_secs(10);

/// The most read of a request to find its `Host`.
const HEAD: usize = 16 * 1024;

/// How long after the VM starts a container may still be coming back.
const SETTLE: Duration = Duration::from_secs(15);

/// What the guest last said runs.
#[derive(Clone, Default)]
struct Picture {
    /// While nobody hears the guest, those that come back when it starts.
    sites: Vec<Site>,
    /// Since when the guest is heard.
    since: Option<Instant>,
    /// Whether the guest was ever heard, so that `sites` can be trusted.
    known: bool,
}

pub struct Web {
    pub port: u16,
    picture: watch::Sender<Picture>,
    /// Where a container publishes the same port.
    published: watch::Sender<Option<Exposure>>,
}

/// Starts to listen, on `port` or where it can. `None` when it cannot at all.
pub fn start<B: Backend>(engine: &Arc<Engine<B>>, port: Option<u16>) -> Option<Arc<Web>> {
    let ports = port.map_or(vec![80, FALLBACK], |port| vec![port]);
    for port in ports {
        match listen(port, false) {
            Ok(listeners) => {
                let port = listeners[0].local_addr().ok()?.port();
                log!("names: on {}", address("", port));
                let web = Arc::new(Web::new(port));
                let _ = engine.domains.set(port);
                tokio::spawn(serve(web.clone(), listeners, engine.clone()));
                return Some(web);
            }
            Err(error) => log!("names: cannot listen on port {port}: {error}"),
        }
    }
    None
}

/// The listeners for IPv4 and, where there is any, IPv6.
fn listen(port: u16, everywhere: bool) -> io::Result<Vec<TcpListener>> {
    let (v4, v6) = if everywhere {
        (Ipv4Addr::UNSPECIFIED, Ipv6Addr::UNSPECIFIED)
    } else {
        (Ipv4Addr::LOCALHOST, Ipv6Addr::LOCALHOST)
    };
    let first = ports::listen((v4, port).into())?;
    // The same one, when any would do.
    let port = first.local_addr()?.port();
    match ports::listen((v6, port).into()) {
        Ok(second) => Ok(vec![first, second]),
        // Browsers try IPv6 first: another program there would answer.
        Err(error) if error.kind() == io::ErrorKind::AddrInUse => Err(error),
        Err(_) => Ok(vec![first]),
    }
}

impl Web {
    fn new(port: u16) -> Self {
        Self {
            port,
            picture: watch::Sender::new(Picture::default()),
            published: watch::Sender::new(None),
        }
    }

    /// The guest starts to say what runs.
    pub fn hearing(&self) {
        self.picture
            .send_modify(|picture| picture.since = Some(Instant::now()));
    }

    pub fn update(&self, sites: Vec<Site>) {
        self.picture.send_modify(|picture| {
            picture.sites = sites;
            picture.known = true;
        });
    }

    /// The guest is gone, and with it all that Docker does not start again.
    pub fn silent(&self) {
        self.picture.send_modify(|picture| {
            picture.since = None;
            picture.sites.retain(|site| site.returns);
        });
    }

    pub fn publish(&self, exposure: Option<Exposure>) {
        self.published.send_if_modified(|current| {
            let changed = *current != exposure;
            *current = exposure;
            changed
        });
    }
}

async fn serve<B: Backend>(web: Arc<Web>, mut listeners: Vec<TcpListener>, engine: Arc<Engine<B>>) {
    let mut published = web.published.subscribe();
    let mut everywhere = false;
    loop {
        let wanted = *published.borrow_and_update() == Some(Exposure::Everywhere);
        if wanted != everywhere || listeners.is_empty() {
            // The old ones first: they have the port. Closing them would cut
            // whoever still waits in line.
            while let Some(Ok(client)) = waiting(&listeners).await {
                web.clone().take(client, engine.clone());
            }
            listeners.clear();
            match listen(web.port, wanted) {
                Ok(new) => (listeners, everywhere) = (new, wanted),
                Err(error) => {
                    log!("names: port {}: {error}", web.port);
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
            }
        }
        tokio::select! {
            _ = published.changed() => {}
            accepted = accept(&listeners) => match accepted {
                Ok(client) => web.clone().take(client, engine.clone()),
                Err(error) => {
                    log!("names: port {}: {error}", web.port);
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }
}

async fn accept(listeners: &[TcpListener]) -> io::Result<TcpStream> {
    poll_fn(|context| {
        for listener in listeners {
            if let Poll::Ready(accepted) = listener.poll_accept(context) {
                return Poll::Ready(accepted.map(|(client, _)| client));
            }
        }
        Poll::Pending
    })
    .await
}

/// One that is there already. `None` for nobody.
async fn waiting(listeners: &[TcpListener]) -> Option<io::Result<TcpStream>> {
    tokio::select! {
        biased;
        accepted = accept(listeners) => Some(accepted),
        () = std::future::ready(()) => None,
    }
}

/// Whom a connection is for.
#[derive(Debug, PartialEq, Eq)]
enum For {
    /// The name in front of the suffix.
    Name(String),
    /// Another name, or none.
    Other,
    /// Not a request.
    Unknown,
}

/// Reads whom the first request is for. `None` for more bytes, please.
fn whom(head: &[u8]) -> Option<For> {
    let method = head
        .iter()
        .take_while(|byte| byte.is_ascii_uppercase())
        .count();
    if method > 10 || head.get(method).is_some_and(|byte| *byte != b' ') {
        return Some(For::Unknown);
    }
    let mut lines = head.split_inclusive(|byte| *byte == b'\n').skip(1);
    lines
        .by_ref()
        .take_while(|line| line.ends_with(b"\n"))
        .find_map(|line| {
            let line = line.trim_ascii();
            if line.is_empty() {
                return Some(For::Other);
            }
            let colon = line.iter().position(|byte| *byte == b':')?;
            if !line[..colon].eq_ignore_ascii_case(b"host") {
                return None;
            }
            let host = String::from_utf8_lossy(line[colon + 1..].trim_ascii());
            Some(domains::name_in(&host).map_or(For::Other, For::Name))
        })
        .or_else(|| (head.len() >= HEAD).then_some(For::Unknown))
}

/// What a name comes to, once looked for.
enum Found {
    Route(Route),
    /// Nothing that would run if the VM started.
    Asleep,
}

impl Web {
    fn take<B: Backend>(self: Arc<Self>, client: TcpStream, engine: Arc<Engine<B>>) {
        tokio::spawn(async move {
            if let Err(error) = self.answer(client, &engine).await {
                log!("names: {error}");
            }
        });
    }

    async fn answer<B: Backend>(
        &self,
        mut client: TcpStream,
        engine: &Arc<Engine<B>>,
    ) -> io::Result<()> {
        client.set_nodelay(true)?;
        let published = *self.published.borrow();
        // From the network: only what a container published there.
        if !ports::came_to_loopback(&client) {
            return match published {
                Some(Exposure::Everywhere) => {
                    ports::carry(client, Vec::new(), self.port, engine).await
                }
                _ => Ok(()),
            };
        }
        let patience = if published.is_some() {
            SILENCE
        } else {
            PATIENCE
        };
        let mut head = Vec::new();
        let whom = loop {
            if let Some(whom) = whom(&head) {
                break whom;
            }
            match timeout(patience, client.read_buf(&mut head)).await {
                Ok(Ok(0)) | Err(_) => break For::Unknown,
                Ok(read) => read?,
            };
        };
        let only_head = head.starts_with(b"HEAD ");
        let page = match whom {
            For::Name(name) => match self.find(&name, engine).await? {
                Found::Route(Route::To { id, port }) => {
                    match self.lead(client, head, id, port, engine).await? {
                        None => return Ok(()),
                        Some((back, problem)) => {
                            client = back;
                            Page::silent(&name, &problem)
                        }
                    }
                }
                Found::Route(Route::Choose(names)) => Page::choose(&name, &names, self.port),
                Found::Route(Route::NoPort(site)) => Page::no_port(&name, &site),
                Found::Route(Route::Index) => {
                    Page::index(&domains::names(&self.picture.borrow().sites), self.port)
                }
                Found::Route(Route::Nobody) => Page::nobody(&name, self.port),
                Found::Asleep => Page::asleep(&name),
            },
            _ if published.is_some() => {
                return ports::carry(client, head, self.port, engine).await;
            }
            For::Other => Page::other(self.port),
            For::Unknown => return Ok(()),
        };
        send(client, &page, only_head).await
    }

    /// Finds where a name leads, waking the VM only for what would run then:
    /// a tab left open on a stopped project must not keep it up.
    async fn find<B: Backend>(&self, name: &str, engine: &Arc<Engine<B>>) -> io::Result<Found> {
        let mut pictures = self.picture.subscribe();
        let state = *engine.state().borrow();
        if matches!(state, EngineState::Stopped | EngineState::Stopping) {
            let picture = pictures.borrow().clone();
            let route = domains::route(&picture.sites, name);
            match route {
                Route::Index => return Ok(Found::Route(route)),
                Route::Nobody if picture.known => return Ok(Found::Asleep),
                _ => drop(engine.machine().await?),
            }
        }
        // It may be on its way: the VM, Docker, or the container.
        let begin = Instant::now();
        loop {
            let picture = pictures.borrow_and_update().clone();
            let settled = picture.since.unwrap_or(begin) + SETTLE;
            let route = domains::route(&picture.sites, name);
            let sure = matches!(route, Route::To { .. } | Route::Index);
            if (sure && picture.since.is_some()) || Instant::now() >= settled {
                return Ok(Found::Route(route));
            }
            if let Ok(Err(_)) = timeout_at(settled, pictures.changed()).await {
                return Ok(Found::Route(route));
            }
        }
    }

    /// Carries the connection to the container. Gives it back with the reason
    /// when nothing answers there.
    async fn lead<B: Backend>(
        &self,
        client: TcpStream,
        head: Vec<u8>,
        id: String,
        port: u16,
        engine: &Arc<Engine<B>>,
    ) -> io::Result<Option<(TcpStream, String)>> {
        let _activity = engine.activity();
        let mut guest = engine.connect(STREAM_PORT).await?;
        let target = StreamTarget::Container { id, port };
        guest
            .write_all(&encode(&target).map_err(io::Error::other)?)
            .await?;
        let mut decoder = FrameDecoder::new();
        let mut buffer = [0; 4096];
        let answer = loop {
            if let Some(answer) = decoder.next_message().map_err(io::Error::other)? {
                break answer;
            }
            match guest.read(&mut buffer).await? {
                0 => {
                    break AgentMessage::Error {
                        message: "hideCore stopped".into(),
                    };
                }
                read => decoder.push(&buffer[..read]),
            }
        };
        if let AgentMessage::Error { message } = answer {
            return Ok(Some((client, message)));
        }
        let guest = ports::with_early(decoder.into_remaining(), guest);
        ports::finished(hidecore_stream::relay(ports::with_early(head, client), guest).await)?;
        Ok(None)
    }
}

/// What hideCore itself answers.
struct Page {
    status: &'static str,
    title: String,
    /// HTML.
    body: String,
}

impl Page {
    fn index(names: &[String], port: u16) -> Self {
        let body = if names.is_empty() {
            "<p>Nothing with pages runs now. What does gets a name here by itself.</p>".to_owned()
        } else {
            links(names, port)
        };
        Self {
            status: "200 OK",
            title: "What runs in hideCore".into(),
            body,
        }
    }

    fn choose(name: &str, names: &[String], port: u16) -> Self {
        Self {
            status: "300 Multiple Choices",
            title: format!("Which one of {name}?"),
            body: format!(
                "<p>It has several. The label <code>{}</code> says which one is meant.</p>{}",
                domains::PORT_LABEL,
                links(names, port)
            ),
        }
    }

    fn no_port(name: &str, site: &str) -> Self {
        Self {
            status: "502 Bad Gateway",
            title: format!("{name} has no pages that hideCore knows of"),
            body: format!(
                "<p>{} does not say on which port they are. Add it to its service in the Compose \
                 file:</p><pre>expose:\n  - \"3000\"</pre>",
                escape(site)
            ),
        }
    }

    fn silent(name: &str, problem: &str) -> Self {
        Self {
            status: "502 Bad Gateway",
            title: format!("{name} does not answer"),
            body: format!("<p>In the container, {}.</p>", escape(problem)),
        }
    }

    fn nobody(name: &str, port: u16) -> Self {
        Self {
            status: "404 Not Found",
            title: format!("Nothing that runs is called {name}"),
            body: format!("<p><a href=\"{}\">What runs now</a></p>", address("", port)),
        }
    }

    fn asleep(name: &str) -> Self {
        Self {
            status: "503 Service Unavailable",
            title: format!("{name} is stopped"),
            body: "<p>hideCore is asleep, and no container of this name starts with it. Start it \
                   in the app, or with <code>docker compose up</code>.</p>"
                .into(),
        }
    }

    fn other(port: u16) -> Self {
        Self {
            status: "404 Not Found",
            title: format!("Nothing publishes port {port}"),
            body: format!("<p><a href=\"{}\">What runs now</a></p>", address("", port)),
        }
    }

    fn html(&self) -> String {
        let title = escape(&self.title);
        format!(
            "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
             <meta name=\"viewport\" content=\"width=device-width\">\
             <title>{title}</title><style>\
             :root{{color-scheme:light dark}}\
             body{{font:16px/1.5 system-ui,sans-serif;max-width:40rem;margin:15vh auto;padding:0 1.5rem}}\
             h1{{font-size:1.4rem}}li{{margin:.4rem 0}}\
             </style><h1>{title}</h1>{}</html>",
            self.body
        )
    }
}

fn links(names: &[String], port: u16) -> String {
    let links = names.iter().map(|name| {
        format!(
            "<li><a href=\"{}\">{}.{SUFFIX}</a></li>",
            escape(&address(name, port)),
            escape(name)
        )
    });
    format!("<ul>{}</ul>", links.collect::<String>())
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

async fn send(mut client: TcpStream, page: &Page, only_head: bool) -> io::Result<()> {
    let html = page.html();
    let mut answer = format!(
        "HTTP/1.1 {}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        page.status,
        html.len()
    );
    if !only_head {
        answer.push_str(&html);
    }
    ports::finished(client.write_all(answer.as_bytes()).await)?;
    ports::finished(client.shutdown().await)?;
    // Closing on what it still sends could take the answer back from it.
    let mut rest = [0; 4096];
    let drain = async { while matches!(client.read(&mut rest).await, Ok(read) if read > 0) {} };
    let _ = timeout(Duration::from_secs(1), drain).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream as StdUnixStream;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use hidecore_core::guest::{
        AGENT_PORT, GUEST_PROTOCOL_VERSION, HostMessage, Protocol, PublishedPort,
    };

    use super::*;
    use crate::engine::Machine;

    #[test]
    fn whom_a_request_is_for() {
        let name = |name: &str| Some(For::Name(name.into()));
        let ours = b"GET / HTTP/1.1\r\nAccept: */*\r\nhost:  Web.Shop.hidecore.localhost:80\r\n";
        assert_eq!(whom(ours), name("web.shop"));
        assert_eq!(whom(&ours[..ours.len() - 1]), None, "a line cut short");
        assert_eq!(whom(b""), None);
        assert_eq!(whom(b"GET"), None);
        assert_eq!(
            whom(b"GET / HTTP/1.1\r\nHost: localhost\r\n"),
            Some(For::Other)
        );
        // A `Host` in the body is not one.
        let body = b"POST / HTTP/1.0\r\n\r\nHost: web.hidecore.localhost\r\n";
        assert_eq!(whom(body), Some(For::Other));
        for not_http in [
            &b"\x16\x03\x01"[..],
            b"SSH-2.0-x\r\n",
            b"get / http",
            b"ABCDEFGHIJKLM",
        ] {
            assert_eq!(whom(not_http), Some(For::Unknown));
        }
        let mut endless = b"GET /".to_vec();
        endless.resize(HEAD, b'a');
        assert_eq!(whom(&endless), Some(For::Unknown));
    }

    /// A guest that says what the test wants, and whose containers answer
    /// with where the connection went and what came.
    #[derive(Default)]
    struct Guest {
        boots: AtomicUsize,
        sites: Mutex<Vec<Site>>,
        ports: Mutex<Vec<PublishedPort>>,
        feeds: Mutex<Vec<StdUnixStream>>,
    }

    impl Guest {
        fn feed(&self) {
            let message = AgentMessage::Containers {
                folders: Vec::new(),
                running: 1,
                ports: self.ports.lock().unwrap().clone(),
                mounts: Vec::new(),
                sites: self.sites.lock().unwrap().clone(),
                machines: Vec::new(),
            };
            let frame = encode(&message).unwrap();
            let mut feeds = self.feeds.lock().unwrap();
            feeds.retain_mut(|feed| feed.write_all(&frame).is_ok());
        }

        fn agent(self: &Arc<Self>, mut stream: StdUnixStream, up: &Mutex<bool>) {
            let mut decoder = FrameDecoder::new();
            let mut buffer = [0; 4096];
            while let Ok(read) = stream.read(&mut buffer) {
                if read == 0 {
                    return;
                }
                decoder.push(&buffer[..read]);
                while let Ok(Some(message)) = decoder.next_message::<HostMessage>() {
                    let reply = match message {
                        HostMessage::Hello { .. } => AgentMessage::Hello {
                            version: GUEST_PROTOCOL_VERSION,
                            kernel: "fake".into(),
                            uptime_ms: 1,
                        },
                        HostMessage::Subscribe => {
                            self.feeds.lock().unwrap().push(stream.try_clone().unwrap());
                            self.feed();
                            continue;
                        }
                        HostMessage::PowerOff => {
                            *up.lock().unwrap() = false;
                            for feed in self.feeds.lock().unwrap().drain(..) {
                                let _ = feed.shutdown(std::net::Shutdown::Both);
                            }
                            AgentMessage::Done
                        }
                        _ => AgentMessage::Done,
                    };
                    let _ = stream.write_all(&encode(&reply).unwrap());
                }
            }
        }

        async fn container(stream: StdUnixStream) -> io::Result<()> {
            stream.set_nonblocking(true)?;
            let mut stream = tokio::net::UnixStream::from_std(stream)?;
            let mut decoder = FrameDecoder::new();
            let target = loop {
                if let Some(target) = decoder.next_message().map_err(io::Error::other)? {
                    break target;
                }
                let mut buffer = [0; 4096];
                let read = stream.read(&mut buffer).await?;
                decoder.push(&buffer[..read]);
            };
            let early = decoder.into_remaining();
            let who = match target {
                StreamTarget::Container { port: 1, .. } => {
                    let message = "nothing <listens>".into();
                    let answer = AgentMessage::Error { message };
                    return stream.write_all(&encode(&answer).unwrap()).await;
                }
                StreamTarget::Container { id, port } => {
                    let answer = encode(&AgentMessage::Done).unwrap();
                    stream.write_all(&answer).await?;
                    format!("{id}:{port}")
                }
                StreamTarget::Port { port } => format!("published:{port}"),
                other => panic!("{other:?}"),
            };
            let (mut ours, theirs) = tokio::io::duplex(64 * 1024);
            let relay = hidecore_stream::relay(theirs, ports::with_early(early, stream));
            let serve = async {
                ours.write_all(format!("{who}\n").as_bytes()).await?;
                let (mut reader, mut writer) = tokio::io::split(ours);
                tokio::io::copy(&mut reader, &mut writer).await?;
                writer.shutdown().await
            };
            tokio::try_join!(relay, serve).map(drop)
        }
    }

    struct FakeMachine {
        guest: Arc<Guest>,
        up: Arc<Mutex<bool>>,
        runtime: tokio::runtime::Handle,
    }

    struct FakeBackend {
        guest: Arc<Guest>,
        runtime: tokio::runtime::Handle,
    }

    impl Backend for FakeBackend {
        type Machine = FakeMachine;

        fn boot(&self) -> io::Result<FakeMachine> {
            self.guest.boots.fetch_add(1, Ordering::SeqCst);
            Ok(FakeMachine {
                guest: self.guest.clone(),
                up: Arc::new(Mutex::new(true)),
                runtime: self.runtime.clone(),
            })
        }
    }

    impl Machine for FakeMachine {
        fn usage(&self) -> Option<hidecore_core::model::VmUsage> {
            None
        }

        fn connect(&self, port: u32) -> io::Result<StdUnixStream> {
            let (ours, theirs) = StdUnixStream::pair()?;
            let (guest, up) = (self.guest.clone(), self.up.clone());
            match port {
                AGENT_PORT => drop(std::thread::spawn(move || guest.agent(theirs, &up))),
                _ => drop(self.runtime.spawn(Guest::container(theirs))),
            }
            Ok(ours)
        }

        fn running(&self) -> bool {
            *self.up.lock().unwrap()
        }

        fn kill(&self) -> io::Result<()> {
            *self.up.lock().unwrap() = false;
            Ok(())
        }

        fn pause(&self) -> io::Result<()> {
            Ok(())
        }

        fn resume(&self) -> io::Result<()> {
            Ok(())
        }
    }

    struct World {
        guest: Arc<Guest>,
        engine: Arc<Engine<FakeBackend>>,
        port: u16,
    }

    impl World {
        fn new(sites: Vec<Site>) -> Self {
            let guest = Arc::new(Guest {
                sites: Mutex::new(sites),
                ..Guest::default()
            });
            let engine = Engine::new(FakeBackend {
                guest: guest.clone(),
                runtime: tokio::runtime::Handle::current(),
            });
            let web = start(&engine, Some(0)).expect("listens");
            let port = web.port;
            tokio::spawn(ports::forward(engine.clone(), Some(web), Arc::new([])));
            Self {
                guest,
                engine,
                port,
            }
        }

        async fn say(&self, text: &str) -> String {
            self.talk(async |mut client| {
                client.write_all(text.as_bytes()).await?;
                client.shutdown().await?;
                let mut answer = String::new();
                client.read_to_string(&mut answer).await?;
                Ok(answer)
            })
            .await
        }

        /// Talks to it, and again when cut or refused, as a browser does: the
        /// listener is opened again when what is published changes.
        async fn talk(&self, how: impl AsyncFn(TcpStream) -> io::Result<String>) -> String {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let talk = async { how(TcpStream::connect(("127.0.0.1", self.port)).await?).await };
                match timeout_at(deadline, talk).await.expect("an answer in time") {
                    Ok(answer) => return answer,
                    Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
        }

        async fn get(&self, host: &str) -> String {
            self.say(&request(host)).await
        }

        fn boots(&self) -> usize {
            self.guest.boots.load(Ordering::SeqCst)
        }

        fn publish(&self, exposure: Option<Exposure>) {
            *self.guest.ports.lock().unwrap() = exposure
                .map(|exposure| PublishedPort {
                    port: self.port,
                    protocol: Protocol::Tcp,
                    exposure,
                })
                .into_iter()
                .collect();
            self.guest.feed();
        }
    }

    fn request(host: &str) -> String {
        format!("GET /a?b HTTP/1.1\r\nHost: {host}\r\nX: y\r\n\r\nbody")
    }

    fn site(name: &str, port: u16, returns: bool) -> Site {
        Site {
            id: format!("id-{name}"),
            name: name.into(),
            ports: vec![port],
            returns,
            ..Site::default()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_name_leads_to_its_container() {
        let world = World::new(vec![site("web", 3000, false), site("dead", 1, false)]);
        // The daemon knows nothing yet: the first request boots the VM.
        let answer = world.get("web.hidecore.localhost").await;
        // Every byte of it arrives, as it was.
        let sent = request("web.hidecore.localhost");
        assert_eq!(answer, format!("id-web:3000\n{sent}"));
        assert_eq!(world.boots(), 1);
        assert_eq!(world.engine.status().domains, Some(world.port));

        let dead = world.get("dead.hidecore.localhost").await;
        assert!(dead.starts_with("HTTP/1.1 502 "), "{dead}");
        assert!(dead.contains("nothing &lt;listens&gt;"), "{dead}");
        let index = world.get("hidecore.localhost").await;
        assert!(index.contains("web.hidecore.localhost"), "{index}");
        // Nobody publishes the port, so other names have nowhere to go.
        assert!(world.get("localhost").await.starts_with("HTTP/1.1 404 "));
        assert_eq!(world.say("hello").await, "");
        let quiet = world.engine.quiet_for();
        assert!(quiet.is_some(), "only what reaches a container is use");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_published_port_is_shared() {
        let world = World::new(vec![site("web", 3000, false)]);
        world.get("web.hidecore.localhost").await;
        for exposure in [Exposure::Loopback, Exposure::Everywhere] {
            world.publish(Some(exposure));
            let theirs = format!("published:{}\n", world.port);
            // The feed takes a moment, and the listener may be opened again.
            let deadline = Instant::now() + Duration::from_secs(5);
            let sent = request("app.localhost");
            while world.say(&sent).await != format!("{theirs}{sent}") {
                assert!(Instant::now() < deadline, "{exposure:?}");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            // Not HTTP, and a client that waits to be spoken to.
            assert_eq!(world.say("hello").await, format!("{theirs}hello"));
            let greeting = async |mut client: TcpStream| {
                let mut greeting = vec![0; theirs.len()];
                client.read_exact(&mut greeting).await?;
                // And they go on, as SMTP or MySQL would.
                client.write_all(b"EHLO").await?;
                let mut answer = [0; 4];
                client.read_exact(&mut answer).await?;
                assert_eq!(&answer, b"EHLO");
                Ok(String::from_utf8(greeting).expect("text"))
            };
            assert_eq!(world.talk(greeting).await, theirs);
            // The names stay beside it.
            let ours = world.get("web.hidecore.localhost").await;
            assert!(ours.starts_with("id-web:3000\n"), "{ours}");
        }
        world.publish(None);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !world
            .get("app.localhost")
            .await
            .starts_with("HTTP/1.1 404 ")
        {
            assert!(Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stopped_vm_wakes_only_for_what_comes_back() {
        let world = World::new(vec![site("once", 80, false), site("always", 80, true)]);
        world.get("once.hidecore.localhost").await;
        world.engine.stop().await.unwrap();
        // The feed ends a moment after the state says so.
        tokio::time::sleep(Duration::from_millis(200)).await;
        for name in ["once.hidecore.localhost", "nobody.hidecore.localhost"] {
            let answer = world.get(name).await;
            assert!(answer.starts_with("HTTP/1.1 503 "), "{answer}");
        }
        world.get("hidecore.localhost").await;
        assert_eq!(world.boots(), 1);
        let answer = world.get("always.hidecore.localhost").await;
        assert!(answer.starts_with("id-always:80\n"), "{answer}");
        assert_eq!(world.boots(), 2);
    }
}
