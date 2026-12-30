//! The names under `hidecore.localhost` (ADR 0021): one listener for all of
//! them on the loopback, which leads each connection to its container, Linux
//! machine or service of Kubernetes (ADR 0038, 14) by the `Host` of its first
//! request, and only passes bytes from there.
//!
//! It shares its port with a container that publishes the same one, or a
//! machine that listens on it: what is not for a name goes there.

use std::future::poll_fn;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, OnceLock};
use std::task::Poll;
use std::time::Duration;

use hidecore_core::domains::{self, Place, Route, SUFFIX, Site, Up, address, secure_address};
use hidecore_core::guest::{Exposure, STREAM_PORT, StreamTarget};
use hidecore_core::kubernetes::State;
use hidecore_core::model::EngineState;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::{Instant, timeout, timeout_at};

use crate::engine::{Backend, Engine};
use crate::ports;

/// When 80 cannot be had.
const FALLBACK: u16 = 7080;

/// How long a client may say nothing before it is taken for one that waits
/// for the server to speak first, when there is a server to pass it to.
pub const SILENCE: Duration = Duration::from_millis(300);
/// The same, with nobody to pass it to.
pub const PATIENCE: Duration = Duration::from_secs(10);

/// The most read of a request to find its `Host`.
const HEAD: usize = 16 * 1024;

/// How long after the VM starts a container may still be coming back.
const SETTLE: Duration = Duration::from_secs(15);

/// How long a request waits for Kubernetes to start. Then a page does.
const STARTS: Duration = Duration::from_secs(5);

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

/// Who has the same port in the guest, and for whom.
pub type Behind = Option<(Exposure, StreamTarget)>;

/// A port of the loopback that is ours, and shared with who has the same one in the
/// guest.
pub struct Door {
    pub port: u16,
    published: watch::Sender<Behind>,
}

pub struct Web {
    door: Arc<Door>,
    /// The one for HTTPS (ADR 0027), if there is one.
    pub secure: OnceLock<Arc<Door>>,
    picture: watch::Sender<Picture>,
}

/// Starts to listen, on `port` or where it can. `None` when it cannot at all.
pub fn start<B: Backend>(engine: &Arc<Engine<B>>, port: Option<u16>) -> Option<Arc<Web>> {
    let (door, listeners) = Door::open(port, 80, FALLBACK).ok()?;
    log!("names: on {}", address("", door.port));
    let _ = engine.domains.set(door.port);
    let web = Arc::new(Web {
        door: door.clone(),
        secure: OnceLock::new(),
        picture: watch::Sender::new(Picture::default()),
    });
    let (this, engine) = (web.clone(), engine.clone());
    tokio::spawn(serve(door, listeners, move |client| {
        this.clone().take(client, engine.clone());
    }));
    Some(web)
}

impl Door {
    /// Listens on `port`, or on the usual one, or on another where that one cannot be
    /// had.
    pub fn open(
        port: Option<u16>,
        usual: u16,
        fallback: u16,
    ) -> io::Result<(Arc<Self>, Vec<TcpListener>)> {
        let mut result = Err(io::ErrorKind::AddrNotAvailable.into());
        for port in port.map_or(vec![usual, fallback], |port| vec![port]) {
            match listen(port, false) {
                Ok(listeners) => {
                    let door = Self {
                        port: listeners[0].local_addr()?.port(),
                        published: watch::Sender::new(None),
                    };
                    return Ok((Arc::new(door), listeners));
                }
                Err(error) => {
                    log!("names: cannot listen on port {port}: {error}");
                    result = Err(error);
                }
            }
        }
        result
    }

    pub fn publish(&self, behind: Behind) {
        self.published.send_if_modified(|current| {
            let changed = *current != behind;
            *current = behind;
            changed
        });
    }

    pub fn behind(&self) -> Behind {
        self.published.borrow().clone()
    }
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
    /// Those there are.
    pub fn doors(&self) -> impl Iterator<Item = &Door> {
        [Some(&self.door), self.secure.get()]
            .into_iter()
            .flatten()
            .map(|door| &**door)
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
}

/// Accepts what comes to a door, for as long as the daemon runs.
pub async fn serve(door: Arc<Door>, mut listeners: Vec<TcpListener>, take: impl Fn(TcpStream)) {
    let mut published = door.published.subscribe();
    let mut everywhere = false;
    loop {
        let wanted = is_everywhere(&published.borrow_and_update());
        if wanted != everywhere || listeners.is_empty() {
            // The old ones first: they have the port. Closing them would cut
            // whoever still waits in line.
            while let Some(Ok(client)) = waiting(&listeners).await {
                take(client);
            }
            listeners.clear();
            match listen(door.port, wanted) {
                Ok(new) => (listeners, everywhere) = (new, wanted),
                Err(error) => {
                    log!("names: port {}: {error}", door.port);
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
            }
        }
        tokio::select! {
            _ = published.changed() => {}
            accepted = accept(&listeners) => match accepted {
                Ok(client) => take(client),
                Err(error) => {
                    log!("names: port {}: {error}", door.port);
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }
}

fn is_everywhere(published: &Behind) -> bool {
    matches!(published, Some((Exposure::Everywhere, _)))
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
    /// A service of Kubernetes, which is not on yet.
    Starting,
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
        let published = self.door.behind();
        // From the network: only what a container published there.
        if !ports::came_to_loopback(&client) {
            return match published {
                Some((Exposure::Everywhere, behind)) => {
                    ports::carry(client, Vec::new(), behind, engine).await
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
        let at = At::Plain(self.door.port);
        let page = match whom {
            For::Name(name) => match self.look_up(&name, at, engine).await? {
                Ok((place, port)) => match self.reach(place, port, engine).await? {
                    Ok(guest) => {
                        let _activity = engine.activity();
                        let client = ports::with_early(head, client);
                        let relayed = hidecore_stream::relay(client, guest).await;
                        return ports::finished(relayed);
                    }
                    Err(problem) => Page::silent(&name, &problem),
                },
                Err(page) => page,
            },
            other => match (published, other) {
                (Some((_, behind)), _) => {
                    return ports::carry(client, head, behind, engine).await;
                }
                (None, For::Unknown) => return Ok(()),
                (None, _) => Page::other(at),
            },
        };
        send(client, &page, only_head).await
    }

    /// The containers that run, every machine, and the services of Kubernetes while it is to
    /// be on.
    fn sites<B: Backend>(&self, picture: &Picture, engine: &Engine<B>) -> Vec<Site> {
        let machines = engine.machines();
        let machines = machines.borrow();
        let machines = machines.iter().map(Site::from);
        let mut sites: Vec<_> = picture.sites.iter().cloned().chain(machines).collect();
        if engine.kubernetes().borrow().wanted {
            sites.extend(engine.services().borrow().sites.iter().cloned());
        }
        sites
    }

    /// Finds where a name leads, waking the VM only for what would run then:
    /// a tab left open on a stopped project must not keep it up.
    async fn find<B: Backend>(&self, name: &str, engine: &Arc<Engine<B>>) -> io::Result<Found> {
        let mut pictures = self.picture.subscribe();
        let mut machines = engine.machines();
        let mut services = engine.services();
        let of_cluster = domains::is_of_cluster(name) && engine.kubernetes().borrow().wanted;
        let state = *engine.state().borrow();
        if matches!(state, EngineState::Stopped | EngineState::Stopping) {
            let picture = pictures.borrow().clone();
            let route = domains::route(&self.sites(&picture, engine), name);
            match route {
                Route::Index | Route::Resting { returns: false, .. } => {
                    return Ok(Found::Route(route));
                }
                Route::Nobody if of_cluster && !services.borrow().known => {
                    drop(engine.machine().await?);
                }
                Route::Nobody if picture.known => return Ok(Found::Asleep),
                _ => drop(engine.machine().await?),
            }
        }
        // It may be on its way: the VM, Docker, or the container.
        let begin = Instant::now();
        loop {
            let picture = pictures.borrow_and_update().clone();
            machines.borrow_and_update();
            let now = services.borrow_and_update().now;
            let route = domains::route(&self.sites(&picture, engine), name);
            let sure = match route {
                Route::To {
                    place: Place::Service(_),
                    ..
                } => now,
                Route::To { .. } | Route::Index | Route::Resting { returns: false, .. } => true,
                _ => of_cluster && now,
            };
            if sure && picture.since.is_some() {
                return Ok(Found::Route(route));
            }
            let settled = if of_cluster && !now {
                begin + STARTS
            } else {
                picture.since.unwrap_or(begin) + SETTLE
            };
            if Instant::now() >= settled {
                return Ok(match of_cluster && !now {
                    true => Found::Starting,
                    false => Found::Route(route),
                });
            }
            let changed = async {
                tokio::select! {
                    changed = pictures.changed() => changed,
                    changed = machines.changed() => changed,
                    changed = services.changed() => changed,
                }
            };
            if let Ok(Err(_)) = timeout_at(settled, changed).await {
                return Ok(Found::Route(route));
            }
        }
    }

    /// Where a name leads, or the page that says why it does not.
    pub async fn look_up<B: Backend>(
        &self,
        name: &str,
        at: At,
        engine: &Arc<Engine<B>>,
    ) -> io::Result<Result<(Place, u16), Page>> {
        let route = match self.find(name, engine).await? {
            Found::Route(route) => route,
            Found::Asleep => return Ok(Err(Page::asleep(name))),
            Found::Starting => {
                let state = engine.kubernetes().borrow().cluster.state.clone();
                return Ok(Err(Page::starting(&state)));
            }
        };
        Ok(Err(match route {
            Route::To { place, port } => return Ok(Ok((place, port))),
            Route::Choose(names) => {
                // Machines have no labels.
                let machines = engine.machines();
                let is_one = machines.borrow().iter().any(|machine| machine.name == name);
                Page::choose(name, &names, !is_one || engine.has_name(name), at)
            }
            Route::NoPort(site) if domains::is_of_cluster(&site) => Page::no_port_in_cluster(name),
            Route::NoPort(site) => Page::no_port(name, &site),
            Route::Quiet(name) => {
                let machines = engine.machines();
                let machines = machines.borrow();
                let machine = machines.iter().find(|machine| machine.name == name);
                Page::quiet(&name, machine.is_none_or(|machine| machine.choices.ports))
            }
            Route::Resting { name, up, .. } => Page::resting(&name, up),
            Route::Index => {
                let sites = self.sites(&self.picture.borrow(), engine);
                Page::index(&domains::names(&sites), at)
            }
            Route::Nobody => Page::nobody(name, at),
        }))
    }

    /// Connects to a port of a container or a machine. The guest's end of a tunnel
    /// ([`hidecore_stream`]), or why nothing answers there.
    pub async fn reach<B: Backend>(
        &self,
        place: Place,
        port: u16,
        engine: &Arc<Engine<B>>,
    ) -> io::Result<Result<impl AsyncRead + AsyncWrite + Unpin + Send + use<B>, String>> {
        let _activity = engine.activity();
        let guest = engine.connect(STREAM_PORT).await?;
        let target = match place {
            Place::Container(id) => StreamTarget::Container { id, port },
            Place::Machine(machine) => StreamTarget::MachinePages { machine, port },
            Place::Service(address) => match address.parse() {
                Ok(address) => StreamTarget::Service { address, port },
                Err(_) => return Ok(Err(format!("{address} is no address that it can have"))),
            },
        };
        ports::ask_for(guest, target).await
    }
}

/// How the client came, for the links on a page: over which of the two, and the port.
#[derive(Clone, Copy, Debug)]
pub enum At {
    Plain(u16),
    Secure(u16),
}

impl At {
    fn address(self, name: &str) -> String {
        match self {
            Self::Plain(port) => address(name, port),
            Self::Secure(port) => secure_address(name, port),
        }
    }

    fn port(self) -> u16 {
        let (Self::Plain(port) | Self::Secure(port)) = self;
        port
    }
}

/// What hideCore itself answers.
pub struct Page {
    pub status: &'static str,
    title: String,
    /// HTML.
    body: String,
}

impl Page {
    fn index(names: &[String], at: At) -> Self {
        let body = if names.is_empty() {
            "<p>Nothing with pages runs now. What does gets a name here by itself.</p>".to_owned()
        } else {
            links(names, at)
        };
        Self {
            status: "200 OK",
            title: "What runs in hideCore".into(),
            body,
        }
    }

    /// `label` is whether one could say which is meant.
    fn choose(name: &str, names: &[String], label: bool, at: At) -> Self {
        let label = if label {
            format!(
                " The label <code>{}</code> says which one is meant.",
                domains::PORT_LABEL
            )
        } else {
            String::new()
        };
        Self {
            status: "300 Multiple Choices",
            title: format!("Which one of {name}?"),
            body: format!("<p>It has several.{label}</p>{}", links(names, at)),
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

    fn no_port_in_cluster(name: &str) -> Self {
        Self {
            status: "502 Bad Gateway",
            title: format!("{name} has no pages that hideCore knows of"),
            body: format!(
                "<p>For that the service needs an address in the cluster, and a TCP port that is \
                 not one of a database or of TLS. Its label <code>{}</code> says which port is \
                 meant.</p>",
                domains::PORT_LABEL
            ),
        }
    }

    fn starting(state: &State) -> Self {
        let (title, body) = match state {
            State::Failed { why } => (
                "Kubernetes did not start",
                format!("<p>The reason: {}.</p>", escape(why.trim_end_matches('.'))),
            ),
            _ => (
                "Kubernetes is starting",
                "<meta http-equiv=\"refresh\" content=\"2\"><p>This page goes on by itself \
                 once it is on.</p>"
                    .to_owned(),
            ),
        };
        Self {
            status: "503 Service Unavailable",
            title: title.to_owned(),
            body,
        }
    }

    pub fn silent(name: &str, problem: &str) -> Self {
        Self {
            status: "502 Bad Gateway",
            title: format!("{name} does not answer"),
            body: format!("<p>The reason: {}.</p>", escape(problem)),
        }
    }

    /// `ports` is whether the machine's are to be reached at all.
    fn quiet(machine: &str, ports: bool) -> Self {
        let body = if ports {
            "<p>The machine runs, and no server in it listens on a port for them. Once one does, \
             it is here.</p>"
                .to_owned()
        } else {
            format!(
                "<p>The machine's ports are turned off. <code>hidecore machine set {} ports \
                 on</code> turns them on.</p>",
                escape(machine)
            )
        };
        Self {
            status: "502 Bad Gateway",
            title: format!("Nothing in {machine} has pages"),
            body,
        }
    }

    /// Asking for a machine does not start it: a tab left open would keep it
    /// up for ever.
    fn resting(machine: &str, up: Up) -> Self {
        let (is, why) = match up {
            Up::Off => ("off", ""),
            _ => ("asleep", "Nobody used it for a while. "),
        };
        Self {
            status: "503 Service Unavailable",
            title: format!("{machine} is {is}"),
            body: format!(
                "<p>{why}Start it in the app, or with <code>hidecore machine start {}</code>. One \
                 that is always to run can be told so there.</p>",
                escape(machine)
            ),
        }
    }

    fn nobody(name: &str, at: At) -> Self {
        Self {
            status: "404 Not Found",
            title: format!("Nothing that runs is called {name}"),
            body: format!("<p><a href=\"{}\">What runs now</a></p>", at.address("")),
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

    fn other(at: At) -> Self {
        Self {
            status: "404 Not Found",
            title: format!("Nothing publishes port {}", at.port()),
            body: format!("<p><a href=\"{}\">What runs now</a></p>", at.address("")),
        }
    }

    pub fn html(&self) -> String {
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

fn links(names: &[String], at: At) -> String {
    let links = names.iter().map(|name| {
        format!(
            "<li><a href=\"{}\">{}.{SUFFIX}</a></li>",
            escape(&at.address(name)),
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
pub(crate) mod tests {
    use std::io::{Read, Write};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use hidecore_core::guest::{
        AGENT_PORT, AgentMessage, GUEST_PROTOCOL_VERSION, HostMessage, Protocol, PublishedPort,
    };
    use hidecore_core::kubernetes::PortHere;
    use hidecore_core::machine;
    use hidecore_core::model::Lost;
    use hidecore_core::protocol::{FrameDecoder, encode};
    use hidecore_platform::ipc::{self, BlockingStream};

    use super::*;
    use crate::cluster::ways::Wanted;
    use crate::engine::{Machine, Services};

    /// Windows asks its user when a program is to be reached from the network, and keeps a rule for
    /// each. The computers of a CI have nobody to ask.
    fn asks_the_user() -> bool {
        cfg!(windows) && std::env::var_os("CI").is_none()
    }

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
    pub(crate) struct Guest {
        boots: AtomicUsize,
        sites: Mutex<Vec<Site>>,
        ports: Mutex<Vec<PublishedPort>>,
        machines: Mutex<Vec<machine::Machine>>,
        feeds: Mutex<Vec<BlockingStream>>,
    }

    impl Guest {
        fn feed(&self) {
            let message = AgentMessage::Containers {
                folders: Vec::new(),
                docker: true,
                running: 1,
                ports: self.ports.lock().unwrap().clone(),
                mounts: Vec::new(),
                sites: self.sites.lock().unwrap().clone(),
                machines: self.machines.lock().unwrap().clone(),
                trouble: None,
                kubernetes: Default::default(),
                windows: Default::default(),
            };
            let frame = encode(&message).unwrap();
            let mut feeds = self.feeds.lock().unwrap();
            feeds.retain_mut(|feed| feed.write_all(&frame).is_ok());
        }

        fn agent(self: &Arc<Self>, mut stream: BlockingStream, up: &Mutex<bool>) {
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

        async fn container(stream: BlockingStream) -> io::Result<()> {
            let mut stream = ipc::adopt(stream)?;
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
                StreamTarget::UdpPort { .. } => {
                    stream.write_all(&early).await?;
                    let (mut reader, mut writer) = tokio::io::split(stream);
                    return tokio::io::copy(&mut reader, &mut writer).await.map(drop);
                }
                StreamTarget::MachinePages { machine, port } => {
                    let answer = encode(&AgentMessage::Done).unwrap();
                    stream.write_all(&answer).await?;
                    format!("{machine}:{port}")
                }
                StreamTarget::Service { address, port } => {
                    let answer = encode(&AgentMessage::Done).unwrap();
                    stream.write_all(&answer).await?;
                    format!("{address}:{port}")
                }
                StreamTarget::MachinePort { machine, port, .. } => {
                    format!("listened on:{machine}:{port}")
                }
                other => panic!("{other:?}"),
            };
            let (mut ours, theirs) = tokio::io::duplex(64 * 1024);
            let relay = hidecore_stream::relay(theirs, ports::with_early(early, stream));
            // One that speaks HTTP.
            if who.ends_with(":8000") {
                let serve = crate::https::tests::serve(ours, who);
                return tokio::join!(relay, serve).0;
            }
            let serve = async {
                ours.write_all(format!("{who}\n").as_bytes()).await?;
                let (mut reader, mut writer) = tokio::io::split(ours);
                tokio::io::copy(&mut reader, &mut writer).await?;
                writer.shutdown().await
            };
            tokio::try_join!(relay, serve).map(drop)
        }
    }

    pub(crate) struct FakeMachine {
        guest: Arc<Guest>,
        up: Arc<Mutex<bool>>,
        runtime: tokio::runtime::Handle,
    }

    pub(crate) struct FakeBackend {
        guest: Arc<Guest>,
        runtime: tokio::runtime::Handle,
    }

    impl Backend for FakeBackend {
        type Machine = FakeMachine;

        fn boot(&self, _: &crate::engine::Waits, _: &AtomicBool) -> io::Result<FakeMachine> {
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

        fn connect(&self, port: u32) -> io::Result<BlockingStream> {
            let (ours, theirs) = BlockingStream::pair()?;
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

    pub(crate) struct World {
        guest: Arc<Guest>,
        pub engine: Arc<Engine<FakeBackend>>,
        pub web: Arc<Web>,
        port: u16,
        ways: watch::Sender<Vec<Wanted>>,
    }

    impl World {
        pub fn new(sites: Vec<Site>) -> Self {
            let guest = Arc::new(Guest {
                sites: Mutex::new(sites),
                ..Guest::default()
            });
            let engine = Engine::new(FakeBackend {
                guest: guest.clone(),
                runtime: tokio::runtime::Handle::current(),
            });
            let web = start(&engine, Some(0)).expect("listens");
            let port = web.door.port;
            let ways = watch::Sender::default();
            tokio::spawn(ports::forward(
                engine.clone(),
                Some(web.clone()),
                Arc::default(),
                ways.subscribe(),
            ));
            Self {
                guest,
                engine,
                web,
                port,
                ways,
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

        fn machines(&self, machines: Vec<machine::Machine>) {
            *self.guest.machines.lock().unwrap() = machines;
            self.guest.feed();
        }

        /// Asks until the answer begins as it should: news takes a moment.
        async fn until(&self, host: &str, start: &str) -> String {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let answer = self.get(host).await;
                if answer.starts_with(start) {
                    return answer;
                }
                assert!(Instant::now() < deadline, "{host}: {answer}");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }

        fn boots(&self) -> usize {
            self.guest.boots.load(Ordering::SeqCst)
        }

        fn publish(&self, exposure: Option<Exposure>) {
            self.publish_on(self.port, exposure);
        }

        pub fn publish_on(&self, port: u16, exposure: Option<Exposure>) {
            *self.guest.ports.lock().unwrap() = exposure
                .map(|exposure| PublishedPort {
                    port,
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

    pub(crate) fn site(name: &str, port: u16, returns: bool) -> Site {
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
        let mut exposures = vec![Exposure::Loopback];
        if !asks_the_user() {
            exposures.push(Exposure::Everywhere);
        }
        for exposure in exposures {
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
    async fn a_udp_port_goes_with_what_had_it() {
        use tokio::net::UdpSocket;

        let world = World::new(vec![site("web", 3000, false)]);
        world.get("web.hidecore.localhost").await;
        let client = UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
        let free = std::net::UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let here = free.local_addr().unwrap().port();
        drop(free);
        let mut kubernetes = world.engine.kubernetes();
        // Its clients are not over for two minutes.
        for round in 0..3 {
            let port = PortHere {
                service: format!("dns-{round}"),
                namespace: "default".into(),
                name: "dns".into(),
                port: 53,
                here,
                protocol: Protocol::Udp,
                lost: None,
            };
            let service = port.service.clone();
            let node = Some(30053);
            world.ways.send_replace(vec![Wanted { port, node }]);
            let is_there = |now: &hidecore_core::kubernetes::Kubernetes| {
                now.ports.iter().any(|port| port.service == service)
            };
            let heard =
                tokio::time::timeout(Duration::from_secs(20), kubernetes.wait_for(is_there));
            assert_eq!(heard.await.unwrap().unwrap().ports[0].lost, None, "{round}");
            client.send_to(b"hello", ("127.0.0.1", here)).await.unwrap();
            let mut answer = [0; 8];
            let answered = client.recv(&mut answer);
            let answered = tokio::time::timeout(Duration::from_secs(20), answered);
            assert_eq!(answered.await.unwrap().unwrap(), 5);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_service_has_its_ports_here() {
        let world = World::new(vec![site("web", 3000, false)]);
        world.get("web.hidecore.localhost").await;
        let taken = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let free = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port_of = |listener: &std::net::TcpListener| listener.local_addr().unwrap().port();
        let (theirs, own) = (port_of(&taken), port_of(&free));
        let all = if asks_the_user() {
            Ipv4Addr::LOCALHOST
        } else {
            Ipv4Addr::UNSPECIFIED
        };
        let everywhere = std::net::TcpListener::bind((all, 0)).unwrap();
        drop(free);
        let wanted = |service: &str, here: u16, node: Option<u16>| Wanted {
            port: PortHere {
                service: service.into(),
                namespace: "default".into(),
                name: service.into(),
                port: here,
                here,
                protocol: Protocol::Tcp,
                lost: None,
            },
            node,
        };
        world.ways.send_replace(vec![
            wanted("behind", world.port, Some(30001)),
            wanted("second", world.port, Some(30002)),
            wanted("own", own, Some(30003)),
            wanted("unlucky", theirs, Some(30004)),
            wanted("without", 9, None),
            wanted("everywhere", port_of(&everywhere), Some(30005)),
        ]);
        let mut kubernetes = world.engine.kubernetes();
        let mut until = async |wanted: &[(&str, Option<Lost>)]| {
            let is_it = |now: &hidecore_core::kubernetes::Kubernetes| {
                let of = |name: &str| now.ports.iter().find(|port| port.service == name);
                let mut wanted = wanted.iter();
                wanted.all(|(name, lost)| of(name).is_some_and(|port| port.lost == *lost))
            };
            let heard = tokio::time::timeout(Duration::from_secs(20), kubernetes.wait_for(is_it));
            let said = heard.await.map(drop);
            assert!(said.is_ok(), "{wanted:?}");
        };
        let greeting = async || {
            let mut client = TcpStream::connect(("127.0.0.1", own)).await?;
            client.shutdown().await?;
            let mut said = String::new();
            client.read_to_string(&mut said).await?;
            io::Result::Ok(said)
        };
        let taken_by_another = Some(Lost::Taken);
        until(&[
            ("behind", None),
            ("second", taken_by_another.clone()),
            ("own", None),
            ("unlucky", taken_by_another.clone()),
            ("everywhere", taken_by_another.clone()),
        ])
        .await;
        let ports = world.engine.kubernetes().borrow().ports.clone();
        assert!(matches!(ports[4].lost, Some(Lost::Other { .. })));
        assert!(
            world.engine.lost_ports().borrow().is_empty(),
            "none of a container's"
        );
        assert_eq!(greeting().await.unwrap(), "published:30003\n");
        let sent = request("app.localhost");
        assert_eq!(world.say(&sent).await, format!("published:30001\n{sent}"));
        // On no other address.
        #[cfg(target_os = "linux")]
        assert!(TcpStream::connect(("127.0.0.2", own)).await.is_err());

        // A container's goes first, and what is let go is taken.
        world.publish_on(own, Some(Exposure::Loopback));
        drop(taken);
        until(&[("own", taken_by_another), ("unlucky", None)]).await;
        assert_eq!(greeting().await.unwrap(), format!("published:{own}\n"));
        world.publish(None);
        until(&[("own", None)]).await;

        // It goes with the service.
        world.ways.send_replace(Vec::new());
        until(&[]).await;
        while greeting().await.is_ok() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_machine_has_a_name_too() {
        let world = World::new(vec![site("web", 3000, false)]);
        world.get("web.hidecore.localhost").await;
        let listens = |name: &str, ports: &[u16]| machine::Machine {
            name: name.into(),
            distro: "alpine".into(),
            release: "3.25".into(),
            running: true,
            ports: ports
                .iter()
                .map(|&port| machine::Port {
                    port,
                    protocol: Protocol::Tcp,
                    taken: false,
                })
                .collect(),
            shells: 0,
            windows: 0,
            left: Vec::new(),
            rest: machine::Rest::Off,
            choices: machine::Choices::default(),
            ssh: Default::default(),
            commands: false,
            snapshots: Vec::new(),
            clones: false,
        };
        let asleep = machine::Machine {
            running: false,
            rest: machine::Rest::Asleep,
            ..listens("ubuntu", &[])
        };
        // The very port the names have.
        let shared = world.port;
        world.machines(vec![listens("dev", &[80, shared]), asleep.clone()]);
        world.until("dev.hidecore.localhost", "dev:80\n").await;
        let its_own = format!("{shared}.dev.hidecore.localhost");
        world.until(&its_own, &format!("dev:{shared}\n")).await;
        // What is for no name is the machine's, as on any other port.
        let listened = format!("listened on:dev:{shared}\n");
        world.until("localhost", &listened).await;
        let index = world.get("hidecore.localhost").await;
        assert!(index.contains("dev.hidecore.localhost"), "{index}");
        let machines = world.engine.machines().borrow().clone();
        assert!(!machines[0].ports[1].taken, "{machines:?}");
        assert!(world.engine.has_name("web"));
        assert!(!world.engine.has_name("dev"), "that is a machine's");

        let page = world.get("3000.ubuntu.hidecore.localhost").await;
        assert!(page.starts_with("HTTP/1.1 503 "), "{page}");
        assert!(page.contains("ubuntu is asleep"), "{page}");

        // Asking for one that sleeps does not start the VM.
        world.engine.stop().await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        world.get("ubuntu.hidecore.localhost").await;
        world.get("dev.hidecore.localhost").await;
        assert_eq!(world.boots(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_service_of_kubernetes_has_a_name() {
        let world = World::new(vec![site("web", 3000, false)]);
        world.get("web.hidecore.localhost").await;
        let services = |now| Services {
            sites: vec![Site {
                id: "10.43.0.9".into(),
                name: "web".into(),
                namespace: Some("default".into()),
                ports: vec![80],
                ..Site::default()
            }],
            known: true,
            now,
        };
        let name = "web.default.k8s.hidecore.localhost";
        let theirs = format!("10.43.0.9:80\n{}", request(name));
        world.engine.note_services(|all| *all = services(true));
        let off = world.get(name).await;
        assert!(off.starts_with("HTTP/1.1 404 "), "it is off: {off}");
        world.engine.note_kubernetes(|now| now.wanted = true);
        assert_eq!(world.get(name).await, theirs);
        let nobody = world.get("other.default.k8s.hidecore.localhost").await;
        assert!(nobody.starts_with("HTTP/1.1 404 "), "{nobody}");
        let index = world.get("hidecore.localhost").await;
        assert!(index.contains(name), "{index}");

        // While it starts a request waits, and then says so.
        world.engine.note_services(|all| *all = services(false));
        let page = world.get(name).await;
        assert!(page.contains("Kubernetes is starting"), "{page}");
        let (answer, ()) = tokio::join!(world.get(name), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            world.engine.note_services(|all| *all = services(true));
        });
        assert_eq!(answer, theirs);
        let failed = State::Failed {
            why: "no <room>.".into(),
        };
        world.engine.note_services(|all| *all = services(false));
        world
            .engine
            .note_kubernetes(|now| now.cluster.state = failed);
        let page = world.get(name).await;
        assert!(page.contains("The reason: no &lt;room&gt;.</p>"), "{page}");

        // It comes back with the engine, and so is a reason to start that.
        world.engine.stop().await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let nobody = world.get("other.default.k8s.hidecore.localhost").await;
        assert!(nobody.contains("is stopped"), "{nobody}");
        assert_eq!(world.boots(), 1);
        let (answer, ()) = tokio::join!(world.get(name), async {
            let mut state = world.engine.state();
            let up = state.wait_for(|state| *state == EngineState::Running);
            up.await.unwrap();
            world.engine.note_services(|all| *all = services(true));
        });
        assert_eq!(answer, theirs);
        assert_eq!(world.boots(), 2);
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
