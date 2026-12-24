//! The names over HTTPS (ADR 0027), with a certificate that the user gives.
//!
//! What asks for another name in its handshake goes on to who has the port in the guest,
//! unread. For ours the TLS ends here, and this is a real HTTP proxy, not the pipe that
//! the names are over HTTP: each request goes where its own `Host` says, and the
//! server there is told that it came over HTTPS.

use std::collections::HashMap;
use std::convert::Infallible;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use hidecore_core::domains::{self, Place};
use http_body_util::{Either, Full};
use hyper::body::{Bytes, Incoming};
use hyper::client::conn::http1::SendRequest;
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode, Uri, Version, upgrade};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::Acceptor;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;

use crate::engine::{Backend, Engine};
use crate::ports;
use crate::web::{At, Door, PATIENCE, Page, SILENCE, Web, serve};

/// When 443 cannot be had.
const FALLBACK: u16 = 7443;

/// The most read of a handshake to find its name.
const HELLO: usize = 64 * 1024;

/// On its way between a server in the guest and the proxy.
const BUFFER: usize = 64 * 1024;

/// How long after its last answer a connection to a server is used again. Servers close
/// theirs after some seconds, Node after five: a request that is just on its way would
/// be lost.
const REUSED: Duration = Duration::from_secs(2);

/// What a proxy in front of a server says of itself. A client that says it too is not
/// believed.
const FORWARDED: [HeaderName; 7] = [
    header::FORWARDED,
    X_FORWARDED_PROTO,
    X_FORWARDED_HOST,
    X_FORWARDED_PORT,
    X_FORWARDED_FOR,
    HeaderName::from_static("x-forwarded-ssl"),
    HeaderName::from_static("x-real-ip"),
];
const X_FORWARDED_PROTO: HeaderName = HeaderName::from_static("x-forwarded-proto");
const X_FORWARDED_HOST: HeaderName = HeaderName::from_static("x-forwarded-host");
const X_FORWARDED_PORT: HeaderName = HeaderName::from_static("x-forwarded-port");
const X_FORWARDED_FOR: HeaderName = HeaderName::from_static("x-forwarded-for");

/// About one connection, not about what goes over it.
const OF_THE_CONNECTION: [HeaderName; 6] = [
    header::CONNECTION,
    HeaderName::from_static("keep-alive"),
    HeaderName::from_static("proxy-connection"),
    header::TE,
    header::TRANSFER_ENCODING,
    header::UPGRADE,
];

/// Reads the user's certificate and its key.
pub fn load(certificate: &Path, key: &Path) -> io::Result<ServerConfig> {
    let in_file = |file: &Path, error: &dyn std::fmt::Display| {
        io::Error::other(format!("{}: {error}", file.display()))
    };
    let chain = CertificateDer::pem_file_iter(certificate)
        .and_then(Iterator::collect::<Result<Vec<_>, _>>)
        .map_err(|error| in_file(certificate, &error))?;
    if chain.is_empty() {
        return Err(in_file(certificate, &"there is no certificate in it"));
    }
    let secret = PrivateKeyDer::from_pem_file(key).map_err(|error| in_file(key, &error))?;
    // ring lacks post-quantum key exchange, which nothing needs that never leaves the
    // computer, and builds everywhere with no tools beyond Rust's.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_no_client_auth()
        .with_single_cert(chain, secret)
        .map_err(|error| match error {
            rustls::Error::InconsistentKeys(_) => in_file(key, &"it is another certificate's key"),
            error => in_file(certificate, &error),
        })?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(config)
}

/// Starts to listen, on `port` or where it can. Returns the port.
pub fn start<B: Backend>(
    engine: &Arc<Engine<B>>,
    web: &Arc<Web>,
    config: ServerConfig,
    port: Option<u16>,
) -> io::Result<u16> {
    let (door, listeners) = Door::open(port, 443, FALLBACK)?;
    let port = door.port;
    log!("names: on {}", domains::secure_address("", port));
    let _ = web.secure.set(door.clone());
    let config = Arc::new(config);
    let (engine, web, this) = (engine.clone(), web.clone(), door.clone());
    tokio::spawn(serve(door, listeners, move |client| {
        let (engine, web) = (engine.clone(), web.clone());
        let (door, config) = (this.clone(), config.clone());
        tokio::spawn(async move {
            if let Err(error) = answer(client, &door, config, web, engine).await {
                log!("names over HTTPS: {error}");
            }
        });
    }));
    Ok(port)
}

/// What a connection begins with.
enum Hello {
    /// A handshake, with the name it is for.
    For(Option<String>),
    /// Something else.
    Unknown,
}

/// Reads the name in a handshake. `None` for more bytes, please.
fn hello(head: &[u8]) -> Option<Hello> {
    let mut acceptor = Acceptor::default();
    let mut rest = head;
    while !rest.is_empty() {
        if acceptor.read_tls(&mut rest).is_err() {
            return Some(Hello::Unknown);
        }
        match acceptor.accept() {
            Ok(Some(accepted)) => {
                let name = accepted.client_hello().server_name().map(str::to_owned);
                return Some(Hello::For(name));
            }
            Ok(None) => {}
            Err(_) => return Some(Hello::Unknown),
        }
    }
    (head.len() >= HELLO).then_some(Hello::Unknown)
}

async fn answer<B: Backend>(
    mut client: TcpStream,
    door: &Door,
    config: Arc<ServerConfig>,
    web: Arc<Web>,
    engine: Arc<Engine<B>>,
) -> io::Result<()> {
    client.set_nodelay(true)?;
    let behind = door.behind();
    // From the network: only what a container published there.
    if !ports::came_to_loopback(&client) {
        return match behind {
            Some((hidecore_core::guest::Exposure::Everywhere, behind)) => {
                ports::carry(client, Vec::new(), behind, &engine).await
            }
            _ => Ok(()),
        };
    }
    let patience = if behind.is_some() { SILENCE } else { PATIENCE };
    let mut head = Vec::new();
    let hello = loop {
        if let Some(hello) = hello(&head) {
            break hello;
        }
        match timeout(patience, client.read_buf(&mut head)).await {
            Ok(Ok(0)) | Err(_) => break Hello::Unknown,
            Ok(read) => read?,
        };
    };
    let is_ours = matches!(&hello, Hello::For(Some(name)) if domains::name_in(name).is_some());
    if !is_ours {
        return match behind {
            Some((_, behind)) => ports::carry(client, head, behind, &engine).await,
            None => Ok(()),
        };
    }
    let handshake = TlsAcceptor::from(config).accept(ports::with_early(head, client));
    // One that does not trust the certificate leaves here, which it may.
    let Ok(Ok(client)) = timeout(PATIENCE, handshake).await else {
        return Ok(());
    };
    let is_h2 = client.get_ref().1.alpn_protocol() == Some(b"h2");
    let proxy = Arc::new(Proxy {
        web,
        engine,
        port: door.port,
        idle: Mutex::default(),
    });
    talk(client, is_h2, proxy).await;
    Ok(())
}

/// Answers the requests of one client until it leaves.
async fn talk<B: Backend>(
    client: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    is_h2: bool,
    proxy: Arc<Proxy<B>>,
) {
    let service = service_fn(move |request| {
        let proxy = proxy.clone();
        async move { Ok::<_, Infallible>(proxy.answer(request).await) }
    });
    let client = TokioIo::new(client);
    // A client that breaks off is no error of ours.
    if is_h2 {
        let server = hyper::server::conn::http2::Builder::new(TokioExecutor::new());
        let _ = server.serve_connection(client, service).await;
    } else {
        let mut server = hyper::server::conn::http1::Builder::new();
        server.timer(TokioTimer::new()).preserve_header_case(true);
        let server = server.serve_connection(client, service);
        let _ = server.with_upgrades().await;
    }
}

type Body = Either<Incoming, Full<Bytes>>;

/// A connection to a server, and since when it may be of use again.
struct Idle {
    server: SendRequest<Incoming>,
    since: Instant,
}

impl Idle {
    /// One that still answers is not ready, and stays.
    fn is_of_use(&self) -> bool {
        let is_old = self.since.elapsed() > REUSED && self.server.is_ready();
        !self.server.is_closed() && !is_old
    }
}

/// Closes the connections to servers that a client has no more use for, until it has
/// none. An open one is use of the engine, and a browser keeps its own to us for
/// minutes: the VM would not go to sleep.
async fn let_go<B: Backend>(proxy: Weak<Proxy<B>>) {
    loop {
        tokio::time::sleep(REUSED).await;
        let Some(proxy) = proxy.upgrade() else { return };
        let mut idle = proxy.idle.lock().expect("never poisoned");
        idle.retain(|_, servers| {
            servers.retain(Idle::is_of_use);
            !servers.is_empty()
        });
        if idle.is_empty() {
            return;
        }
    }
}

/// For one client.
struct Proxy<B: Backend> {
    web: Arc<Web>,
    engine: Arc<Engine<B>>,
    port: u16,
    /// Connections to servers, to use again when their answer has gone through.
    idle: Mutex<HashMap<(Place, u16), Vec<Idle>>>,
}

impl<B: Backend> Proxy<B> {
    async fn answer(self: &Arc<Self>, request: Request<Incoming>) -> Response<Body> {
        let host = host(&request).unwrap_or_default().to_owned();
        let Some(name) = domains::name_in(&host) else {
            // The handshake was for one of ours, and this is not.
            let mut response = Response::new(Either::Right(Full::default()));
            *response.status_mut() = StatusCode::MISDIRECTED_REQUEST;
            return response;
        };
        let at = At::Secure(self.port);
        let page = match self.web.look_up(&name, at, &self.engine).await {
            Ok(Ok(to)) => match self.pass(request, &host, to).await {
                Ok(response) => return response,
                Err(problem) => Page::silent(&name, &problem),
            },
            Ok(Err(page)) => page,
            Err(error) => Page::silent(&name, &error.to_string()),
        };
        answer_with(&page)
    }

    /// Passes a request on, and its answer back. The error is for the user.
    async fn pass(
        self: &Arc<Self>,
        mut request: Request<Incoming>,
        host: &str,
        to: (Place, u16),
    ) -> Result<Response<Body>, String> {
        let upgrade = upgrade_of(request.headers());
        let ours = upgrade.is_some().then(|| upgrade::on(&mut request));
        prepare(&mut request, host, self.port, upgrade.as_ref())?;
        // One that was open may have closed just now. The request was not sent then.
        while let Some(mut server) = self.idle(&to) {
            match server.try_send_request(request).await {
                Ok(response) => {
                    self.keep(to, server);
                    return finish(response, ours, upgrade);
                }
                Err(mut error) => match error.take_message() {
                    Some(unsent) => request = unsent,
                    None => return Err(problem(&error.into_error())),
                },
            }
        }
        let mut server = self.connect(to.clone()).await?;
        let response = server.send_request(request).await;
        let response = response.map_err(|error| problem(&error))?;
        self.keep(to, server);
        finish(response, ours, upgrade)
    }

    fn idle(&self, to: &(Place, u16)) -> Option<SendRequest<Incoming>> {
        let mut idle = self.idle.lock().expect("never poisoned");
        let servers = idle.get_mut(to)?;
        servers.retain(Idle::is_of_use);
        let ready = servers.iter().position(|idle| idle.server.is_ready())?;
        Some(servers.swap_remove(ready).server)
    }

    fn keep(self: &Arc<Self>, to: (Place, u16), server: SendRequest<Incoming>) {
        if server.is_closed() {
            return;
        }
        let mut idle = self.idle.lock().expect("never poisoned");
        let is_first = idle.is_empty();
        let since = Instant::now();
        idle.entry(to).or_default().push(Idle { server, since });
        if is_first {
            tokio::spawn(let_go(Arc::downgrade(self)));
        }
    }

    async fn connect(&self, (place, port): (Place, u16)) -> Result<SendRequest<Incoming>, String> {
        let guest = self.web.reach(place, port, &self.engine).await;
        let guest = guest.map_err(|error| error.to_string())??;
        let (ours, theirs) = tokio::io::duplex(BUFFER);
        let engine = self.engine.clone();
        tokio::spawn(async move {
            // It is use for as long as it is open, as over HTTP.
            let _activity = engine.activity();
            let _ = hidecore_stream::relay(theirs, guest).await;
        });
        let mut client = hyper::client::conn::http1::Builder::new();
        client.preserve_header_case(true);
        let (server, connection) = client
            .handshake(TokioIo::new(ours))
            .await
            .map_err(|error| problem(&error))?;
        tokio::spawn(connection.with_upgrades());
        Ok(server)
    }
}

fn problem(error: &hyper::Error) -> String {
    if error.is_incomplete_message() {
        "it closed the connection without an answer".to_owned()
    } else {
        format!("it does not speak HTTP as expected: {error}")
    }
}

/// The name a request is for: HTTP/2 has it in the address.
fn host(request: &Request<Incoming>) -> Option<&str> {
    match request.uri().authority() {
        Some(authority) => Some(authority.as_str()),
        None => request.headers().get(header::HOST)?.to_str().ok(),
    }
}

/// The protocol that a request asks to go on with, as WebSockets do.
fn upgrade_of(headers: &HeaderMap) -> Option<HeaderValue> {
    let asks = words(headers).any(|word| word.eq_ignore_ascii_case("upgrade"));
    headers.get(header::UPGRADE).filter(|_| asks).cloned()
}

/// The words of `Connection`, which are names of other headers too.
fn words(headers: &HeaderMap) -> impl Iterator<Item = &str> {
    headers
        .get_all(header::CONNECTION)
        .into_iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
}

fn drop_what_is_of_the_connection(headers: &mut HeaderMap) {
    let named: Vec<HeaderName> = words(headers)
        .filter_map(|word| word.parse().ok())
        .collect();
    for name in OF_THE_CONNECTION.iter().chain(&named) {
        headers.remove(name);
    }
}

/// Makes the request the one that the server is to have.
fn prepare(
    request: &mut Request<Incoming>,
    host: &str,
    port: u16,
    upgrade: Option<&HeaderValue>,
) -> Result<(), String> {
    if request.method() == Method::CONNECT {
        return Err("this is no way to it".into());
    }
    let path = request.uri().path_and_query().cloned();
    *request.uri_mut() = path.map_or_else(|| Uri::from_static("/"), Uri::from);
    *request.version_mut() = Version::HTTP_11;
    let headers = request.headers_mut();
    drop_what_is_of_the_connection(headers);
    // The answer to it comes from here, once the server asks for the rest.
    headers.remove(header::EXPECT);
    for name in FORWARDED {
        headers.remove(name);
    }
    let host = HeaderValue::from_str(host).map_err(|error| error.to_string())?;
    headers.insert(header::HOST, host.clone());
    headers.insert(X_FORWARDED_HOST, host);
    headers.insert(X_FORWARDED_PROTO, HeaderValue::from_static("https"));
    headers.insert(X_FORWARDED_PORT, port.into());
    headers.insert(X_FORWARDED_FOR, HeaderValue::from_static("127.0.0.1"));
    // HTTP/2 may split it, and HTTP/1.1 has it once.
    let cookies: Vec<_> = headers.get_all(header::COOKIE).iter().cloned().collect();
    if cookies.len() > 1 {
        let cookies: Vec<_> = cookies.iter().map(HeaderValue::as_bytes).collect();
        let all = HeaderValue::from_bytes(&cookies.join(&b"; "[..]));
        headers.insert(header::COOKIE, all.map_err(|error| error.to_string())?);
    }
    if let Some(upgrade) = upgrade {
        headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
        headers.insert(header::UPGRADE, upgrade.clone());
    }
    Ok(())
}

/// Makes an answer the one that the client is to have, and goes on with what both
/// agreed on.
fn finish(
    mut response: Response<Incoming>,
    ours: Option<upgrade::OnUpgrade>,
    upgrade: Option<HeaderValue>,
) -> Result<Response<Body>, String> {
    let agreed = response.status() == StatusCode::SWITCHING_PROTOCOLS;
    if agreed && ours.is_none() {
        return Err("it changed to a protocol that nobody asked for".into());
    }
    let theirs = agreed.then(|| upgrade::on(&mut response));
    let protocol = response.headers().get(header::UPGRADE).cloned();
    let headers = response.headers_mut();
    drop_what_is_of_the_connection(headers);
    // The browser would refuse the name over HTTP from then on, and look for another
    // way to it that is not there.
    headers.remove(header::STRICT_TRANSPORT_SECURITY);
    headers.remove(header::ALT_SVC);
    if agreed {
        headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
        if let Some(protocol) = protocol.or(upgrade) {
            headers.insert(header::UPGRADE, protocol);
        }
    }
    if let (Some(ours), Some(theirs)) = (ours, theirs) {
        tokio::spawn(async move {
            if let (Ok(ours), Ok(theirs)) = tokio::join!(ours, theirs) {
                hidecore_stream::join(TokioIo::new(ours), TokioIo::new(theirs)).await;
            }
        });
    }
    *response.version_mut() = Version::default();
    Ok(response.map(Either::Left))
}

fn answer_with(page: &Page) -> Response<Body> {
    let mut response = Response::new(Either::Right(Full::from(page.html())));
    let code = page.status.split(' ').next().unwrap_or_default();
    *response.status_mut() = StatusCode::from_bytes(code.as_bytes()).unwrap_or(StatusCode::OK);
    let headers = response.headers_mut();
    let html = HeaderValue::from_static("text/html; charset=utf-8");
    headers.insert(header::CONTENT_TYPE, html);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::Ordering;

    use hidecore_core::guest::Exposure;
    use http_body_util::BodyExt;
    use rustls::pki_types::ServerName;
    use rustls::{ClientConfig, RootCertStore};
    use tokio::io::AsyncWriteExt;
    use tokio::io::DuplexStream;
    use tokio_rustls::TlsConnector;
    use tokio_rustls::client::TlsStream;

    use super::*;
    use crate::web::tests::{World, site};

    /// A server as in a container: says who it is and what it was asked.
    pub(crate) async fn serve(client: DuplexStream, who: String) {
        let service = service_fn(move |mut request: Request<Incoming>| {
            let who = who.clone();
            async move {
                let mut response = Response::new(Full::<Bytes>::default());
                let headers = response.headers_mut();
                headers.insert("strict-transport-security", "max-age=9".parse().unwrap());
                headers.insert("x-own", "kept".parse().unwrap());
                if request.headers().contains_key(header::UPGRADE) {
                    headers.insert(header::CONNECTION, "Upgrade".parse().unwrap());
                    headers.insert(header::UPGRADE, "echo".parse().unwrap());
                    *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
                    let much = request.uri().path() == "/much";
                    tokio::spawn(async move {
                        let mut both = TokioIo::new(upgrade::on(&mut request).await.unwrap());
                        both.write_all(b"welcome ").await.unwrap();
                        if much {
                            both.write_all(&vec![b'#'; MUCH]).await.unwrap();
                        }
                        let (mut reader, mut writer) = tokio::io::split(both);
                        let _ = tokio::io::copy(&mut reader, &mut writer).await;
                    });
                    return Ok::<_, Infallible>(response);
                }
                let mut said = format!("{who} {} {}\n", request.method(), request.uri());
                for (name, value) in request.headers() {
                    said += &format!("{name}: {}\n", value.to_str().unwrap());
                }
                let body = request.into_body().collect().await.unwrap().to_bytes();
                said += &String::from_utf8_lossy(&body);
                *response.body_mut() = said.into();
                Ok(response)
            }
        });
        let _ = hyper::server::conn::http1::Builder::new()
            .serve_connection(TokioIo::new(client), service)
            .with_upgrades()
            .await;
    }

    /// More than the sockets on the way hold.
    const MUCH: usize = 5_000_000;

    struct Secure {
        world: World,
        port: u16,
        roots: Arc<RootCertStore>,
        folder: tempfile::TempDir,
    }

    impl Secure {
        fn new() -> Self {
            let world = World::new(vec![
                site("web", 8000, false),
                site("other", 8000, false),
                site("dead", 1, false),
            ]);
            let folder = tempfile::tempdir().unwrap();
            let names = ["hidecore.localhost", "*.hidecore.localhost"].map(str::to_owned);
            let own = rcgen::generate_simple_self_signed(names).unwrap();
            let (certificate, key) = (folder.path().join("c.pem"), folder.path().join("k.pem"));
            std::fs::write(&certificate, own.cert.pem()).unwrap();
            std::fs::write(&key, own.signing_key.serialize_pem()).unwrap();
            let tls = load(&certificate, &key).unwrap();
            let port = start(&world.engine, &world.web, tls, Some(0)).unwrap();
            let mut roots = RootCertStore::empty();
            roots.add(own.cert.der().clone()).unwrap();
            Self {
                world,
                port,
                roots: Arc::new(roots),
                folder,
            }
        }

        async fn connect(&self, name: &str, protocol: &str) -> TlsStream<TcpStream> {
            #[allow(deprecated)]
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let mut config = ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(self.roots.clone())
                .with_no_client_auth();
            config.alpn_protocols = vec![protocol.into()];
            let name = ServerName::try_from(name.to_owned()).unwrap();
            // The listener is opened again when what is published changes.
            loop {
                let Ok(client) = TcpStream::connect(("127.0.0.1", self.port)).await else {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                };
                let connector = TlsConnector::from(Arc::new(config));
                return connector.connect(name, client).await.unwrap();
            }
        }

        async fn say(&self, name: &str, text: &str) -> String {
            let mut client = self.connect(name, "http/1.1").await;
            client.write_all(text.as_bytes()).await.unwrap();
            let mut answer = Vec::new();
            // Some leave without a word of farewell.
            let _ = client.read_to_end(&mut answer).await;
            String::from_utf8(answer).unwrap()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_arrives_as_one_over_https() {
        let secure = Secure::new();
        let name = "web.hidecore.localhost";
        let request = format!(
            "POST /a?b=c HTTP/1.1\r\nHost: {name}\r\nX-Forwarded-Proto: http\r\n\
             X-Real-IP: 9.9.9.9\r\nConnection: close, X-Hop\r\nX-Hop: 1\r\nX-Mine: 2\r\n\
             Cookie: a=1\r\nContent-Length: 4\r\n\r\nbody"
        );
        let answer = secure.say(name, &request).await;
        let lower = answer.to_lowercase();
        assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
        assert!(answer.contains("id-web:8000 POST /a?b=c\n"), "{answer}");
        assert!(answer.ends_with("body"), "{answer}");
        let port = secure.port;
        for line in [
            &*format!("\nhost: {name}\n"),
            &format!("\nx-forwarded-host: {name}\n"),
            "\nx-forwarded-proto: https\n",
            &format!("\nx-forwarded-port: {port}\n"),
            "\nx-mine: 2\n",
            "\ncookie: a=1\n",
            "\nx-own: kept\r\n",
        ] {
            assert!(lower.contains(line), "{line:?} in {answer}");
        }
        for gone in ["9.9.9.9", "x-hop", "strict-transport", "proto: http\n"] {
            assert!(!lower.contains(gone), "{gone:?} in {answer}");
        }
        // Each request goes by its own name, also on one connection.
        let request = |name: &str, more: &str| {
            format!("GET / HTTP/1.1\r\nHost: {name}.hidecore.localhost\r\n{more}\r\n")
        };
        let several = [
            request("web", ""),
            request("other", ""),
            request("web", ""),
            request("dead", ""),
            request("hidecore.localhost.evil", "").replace(".hidecore.localhost\r", "\r"),
            request("nobody", "Connection: close\r\n"),
        ];
        let answers = secure.say(name, &several.concat()).await;
        assert_eq!(answers.matches("id-web:8000 GET").count(), 2, "{answers}");
        assert_eq!(answers.matches("id-other:8000 GET").count(), 1, "{answers}");
        assert!(answers.contains("HTTP/1.1 502 "), "{answers}");
        assert!(answers.contains("nothing &lt;listens&gt;"), "{answers}");
        assert!(answers.contains("HTTP/1.1 421 "), "{answers}");
        // The links stay on HTTPS.
        let all = format!("href=\"https://hidecore.localhost:{port}\"");
        assert!(answers.contains(&all), "{answers}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn many_requests_at_once_over_http_2() {
        let secure = Secure::new();
        let client = secure.connect("web.hidecore.localhost", "h2").await;
        let executor = TokioExecutor::new();
        let (server, connection) =
            hyper::client::conn::http2::handshake(executor, TokioIo::new(client))
                .await
                .unwrap();
        tokio::spawn(connection);
        let ask = |name: &'static str, number: usize| {
            let mut server = server.clone();
            async move {
                let request = Request::post(format!("https://{name}.hidecore.localhost/{number}"))
                    .header("cookie", "a=1")
                    .header("cookie", "b=2")
                    .body(Full::<Bytes>::from(vec![b'x'; 200_000]))
                    .unwrap();
                let response = server.send_request(request).await.unwrap();
                assert_eq!(response.status(), 200);
                assert!(!response.headers().contains_key("strict-transport-security"));
                let body = response.into_body().collect().await.unwrap().to_bytes();
                let said = String::from_utf8(body.to_vec()).unwrap();
                let first = format!("id-{name}:8000 POST /{number}\n");
                assert!(said.starts_with(&first), "{}", &said[..200]);
                assert!(said.contains("cookie: a=1; b=2\n"));
                assert!(said.contains(&format!("host: {name}.hidecore.localhost\n")));
                assert!(said.ends_with(&"x".repeat(200_000)));
            }
        };
        let all = (0..20).map(|number| ask(if number % 2 == 0 { "web" } else { "other" }, number));
        let all: Vec<_> = all.map(tokio::spawn).collect();
        for one in all {
            timeout(Duration::from_secs(20), one)
                .await
                .expect("in time")
                .unwrap();
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_connection_goes_on_as_something_else() {
        let secure = Secure::new();
        let mut client = secure.connect("web.hidecore.localhost", "http/1.1").await;
        let request = "GET /socket HTTP/1.1\r\nHost: web.hidecore.localhost\r\n\
                       Connection: keep-alive, Upgrade\r\nUpgrade: echo\r\n\r\n";
        client.write_all(request.as_bytes()).await.unwrap();
        let mut said = Vec::new();
        while !said.ends_with(b"welcome ") {
            let read = client.read_buf(&mut said);
            assert_ne!(timeout(PATIENCE, read).await.unwrap().unwrap(), 0);
        }
        let said = String::from_utf8(said).unwrap().to_lowercase();
        assert!(said.starts_with("http/1.1 101 "), "{said}");
        assert!(said.contains("upgrade: echo\r\n"), "{said}");
        client.write_all(b"hello").await.unwrap();
        let mut echo = [0; 5];
        client.read_exact(&mut echo).await.unwrap();
        assert_eq!(&echo, b"hello");
    }

    /// TLS keeps what does not go out at once, until somebody flushes it.
    #[tokio::test(flavor = "multi_thread")]
    async fn all_of_it_arrives_while_the_connection_stays_open() {
        let secure = Secure::new();
        let request = "GET /much HTTP/1.1\r\nHost: web.hidecore.localhost\r\n\
                       Connection: keep-alive, Upgrade\r\nUpgrade: echo\r\n\r\n";
        for _ in 0..10 {
            let mut client = secure.connect("web.hidecore.localhost", "http/1.1").await;
            client.write_all(request.as_bytes()).await.unwrap();
            // All on the way is full by then.
            tokio::time::sleep(Duration::from_millis(50)).await;
            let mut came = 0;
            let mut buffer = vec![0; 100_000];
            while came < MUCH {
                let read = timeout(PATIENCE, client.read(&mut buffer)).await;
                let read = read.unwrap_or_else(|_| panic!("the last {} stay behind", MUCH - came));
                let read = read.unwrap();
                assert_ne!(read, 0);
                came += buffer[..read].iter().filter(|&&byte| byte == b'#').count();
            }
            assert_eq!(came, MUCH);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_that_only_stays_is_no_use() {
        let secure = Secure::new();
        let active = || secure.world.engine.active.load(Ordering::SeqCst);
        let mut client = secure.connect("web.hidecore.localhost", "http/1.1").await;
        // Again after it was let go of.
        for _ in 0..2 {
            let request = "GET / HTTP/1.1\r\nHost: web.hidecore.localhost\r\n\r\n";
            client.write_all(request.as_bytes()).await.unwrap();
            let mut said = Vec::new();
            while !String::from_utf8_lossy(&said).contains("x-forwarded-for: 127.0.0.1\n") {
                let read = timeout(PATIENCE, client.read_buf(&mut said)).await;
                assert_ne!(read.unwrap().unwrap(), 0);
            }
            assert_eq!(active(), 1);
            let deadline = Instant::now() + Duration::from_secs(20);
            while active() > 0 {
                assert!(Instant::now() < deadline);
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_is_not_ours_goes_on_unread() {
        let secure = Secure::new();
        let mut client = TcpStream::connect(("127.0.0.1", secure.port))
            .await
            .unwrap();
        client.write_all(b"\x16\x03 no handshake").await.unwrap();
        client.shutdown().await.unwrap();
        let mut answer = Vec::new();
        let _ = client.read_to_end(&mut answer).await;
        assert_eq!(answer, b"");

        // The guest is not heard before something is asked of it.
        secure
            .say(
                "web.hidecore.localhost",
                "GET / HTTP/1.0\r\nHost: web.hidecore.localhost\r\n\r\n",
            )
            .await;
        secure
            .world
            .publish_on(secure.port, Some(Exposure::Loopback));
        let deadline = Instant::now() + Duration::from_secs(10);
        let theirs = format!("published:{}\n", secure.port);
        // A handshake for another name, as `curl https://localhost` begins.
        let mut other = Vec::new();
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(secure.roots.clone())
            .with_no_client_auth();
        let name = ServerName::try_from("localhost").unwrap();
        rustls::ClientConnection::new(Arc::new(config), name)
            .unwrap()
            .write_tls(&mut other)
            .unwrap();
        loop {
            let talk = async {
                let mut client = TcpStream::connect(("127.0.0.1", secure.port)).await?;
                client.write_all(&other).await?;
                client.shutdown().await?;
                let mut answer = Vec::new();
                client.read_to_end(&mut answer).await?;
                io::Result::Ok(answer)
            };
            let answer = talk.await.unwrap_or_default();
            if answer == [theirs.as_bytes(), &other].concat() {
                break;
            }
            assert!(Instant::now() < deadline, "{answer:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // And ours is still ours.
        let ours = "GET / HTTP/1.0\r\nHost: web.hidecore.localhost\r\n\r\n";
        let answer = secure.say("web.hidecore.localhost", ours).await;
        assert!(answer.contains("id-web:8000 GET /"), "{answer}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_certificate_that_is_none() {
        let secure = Secure::new();
        let at = |name: &str| secure.folder.path().join(name);
        let missing = load(&at("gone.pem"), &at("k.pem")).unwrap_err().to_string();
        assert!(missing.contains("gone.pem"), "{missing}");
        // The two mixed up.
        assert!(load(&at("k.pem"), &at("c.pem")).is_err());
        let other = rcgen::generate_simple_self_signed(["x".to_owned()]).unwrap();
        std::fs::write(at("other.pem"), other.signing_key.serialize_pem()).unwrap();
        let mixed = load(&at("c.pem"), &at("other.pem"))
            .unwrap_err()
            .to_string();
        assert!(mixed.contains("another certificate's"), "{mixed}");
    }
}
