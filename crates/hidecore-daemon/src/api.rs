//! What the daemon reads of Docker's API on its way to the engine: which folders a
//! container is to have, for one that is not shared to be refused ([`unshared`]), and on
//! Windows the paths of this computer, which are others for the engine (ADR 0033, 5). What
//! is translated, and how, is in [`hidecore_core::drives`]. There it also warns of a database
//! in a folder that keeps no owners ([`owners`]).
//!
//! Each connection of a client has one to the engine, as without this. Any other request or
//! answer goes through as it comes, piece by piece, and a connection that both sides turn
//! into something else, as `attach` and `exec` do, is theirs from then on.
//!
//! [`unshared`]: crate::unshared

mod ends;
mod owners;

use std::convert::Infallible;
use std::io;
use std::pin::{Pin, pin};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use hidecore_core::drives::{self, Holds};
use http_body_util::{BodyExt, Either, Full};
use hyper::body::{Bytes, Frame, Incoming, SizeHint};
use hyper::client::conn::http1::SendRequest;
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode, upgrade};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::task::JoinHandle;

use crate::ports;
use ends::{Asking, Client, End, Told};

/// The most of a request that is read before it goes on: far more than a container takes.
const LONGEST: usize = 16 << 20;

/// What HTTP/2 begins with. Docker's tools speak it only inside of a connection that they
/// turned into one, but another client may at once.
const HTTP_2: &[u8] = b"PRI ";

type Body = Either<Begun, Full<Bytes>>;

/// The body of a request, which says once it is gone that the request is.
struct Asked {
    body: Body,
    _asking: Asking,
}

/// Says why a container is not to be made with these folders, by their paths for the engine.
pub type Refuse = Arc<dyn Fn(Vec<String>) -> Refusal + Send + Sync>;
pub type Refusal = Pin<Box<dyn Future<Output = Option<String>> + Send>>;

/// The path to ask the engine by instead of another of its paths. It may look at the disk.
pub type Name = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// What is done to what goes through.
#[derive(Clone)]
pub struct Reads {
    /// The engine has other paths.
    pub translate: bool,
    /// What it is asked by, once translated.
    pub name: Option<Name>,
    pub refuse: Option<Refuse>,
    /// The fast folders, by their paths for the engine.
    pub fast: Arc<[String]>,
}

impl Default for Reads {
    /// What this system cannot do without.
    fn default() -> Self {
        Self {
            translate: cfg!(windows),
            name: None,
            refuse: None,
            fast: Arc::default(),
        }
    }
}

/// Carries a client's connection to the engine's, until both are done.
pub async fn carry(
    mut client: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    engine: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    reads: Reads,
) -> io::Result<()> {
    let mut early = Vec::new();
    while early.len() < HTTP_2.len() && HTTP_2.starts_with(&early) {
        if client.read_buf(&mut early).await? == 0 {
            return Ok(());
        }
    }
    let is_http_2 = early.starts_with(HTTP_2);
    let client = ports::with_early(early, client);
    if is_http_2 {
        // There is no way to it, but it need not fail for that.
        hidecore_stream::join(client, engine).await;
        return Ok(());
    }
    let end = Arc::new(End::default());
    let client = Client::new(client);
    let mut ended = pin!(client.ended(end.clone()));
    let (sender, connection) = hyper::client::conn::http1::Builder::new()
        .preserve_header_case(true)
        .handshake(TokioIo::new(Told::new(engine, end.clone())))
        .await
        .map_err(io::Error::other)?;
    let connection = tokio::spawn(connection.with_upgrades());
    let engine = Arc::new(Through {
        reads,
        end,
        sender: tokio::sync::Mutex::new(sender),
        after: Mutex::default(),
    });
    let service = service_fn({
        let engine = engine.clone();
        move |request| {
            let engine = engine.clone();
            async move { Ok::<_, Infallible>(engine.answer(request).await) }
        }
    });
    // A client that breaks off is no error of ours.
    let mut served = pin!(
        hyper::server::conn::http1::Builder::new()
            .preserve_header_case(true)
            .half_close(true)
            .serve_connection(TokioIo::new(client), service)
            .with_upgrades()
    );
    let mut has_ended = false;
    loop {
        tokio::select! {
            biased;
            _ = &mut served => break,
            () = &mut ended, if !has_ended => has_ended = true,
        }
    }
    let after = engine.after.lock().expect("never poisoned").take();
    match after {
        Some(after) => {
            let _ = after.await;
        }
        // Who waits for an answer that never ends, as `docker events` does, has left.
        None => connection.abort(),
    }
    Ok(())
}

/// Whether the engine's connection ends with this answer: it does not say how long it is, as
/// after `attach` without an upgrade.
fn is_the_last(response: &Response<Incoming>) -> bool {
    let status = response.status();
    let is_empty = status.is_informational()
        || matches!(status, StatusCode::NO_CONTENT | StatusCode::NOT_MODIFIED);
    let says = |name| response.headers().contains_key(name);
    !is_empty && !says(header::CONTENT_LENGTH) && !says(header::TRANSFER_ENCODING)
}

/// What to say where the engine did not answer, or not to the end.
fn gone(error: hyper::Error) -> (StatusCode, String) {
    let why = if error.is_parse() {
        error.to_string()
    } else {
        // In whatever way: `hidecore stop`, for one, ends the engine at once.
        "the engine stopped before it had answered".to_owned()
    };
    (StatusCode::BAD_GATEWAY, why)
}

struct Through {
    reads: Reads,
    end: Arc<End>,
    sender: tokio::sync::Mutex<SendRequest<Asked>>,
    /// What the connection was turned into, once it is.
    after: Mutex<Option<JoinHandle<()>>>,
}

impl Through {
    async fn answer(&self, request: Request<Incoming>) -> Response<Body> {
        match self.pass(request).await {
            Ok(response) => response,
            Err((status, why)) => {
                // As the engine has its own errors.
                let body = serde_json::json!({ "message": format!("hideCore: {why}") });
                let mut response = Response::new(whole(body.to_string()));
                *response.status_mut() = status;
                let kind = HeaderValue::from_static("application/json");
                response.headers_mut().insert(header::CONTENT_TYPE, kind);
                response
            }
        }
    }

    async fn pass(
        &self,
        mut request: Request<Incoming>,
    ) -> Result<Response<Body>, (StatusCode, String)> {
        let asking = Asking::new(&self.end);
        let (method, path) = (request.method().as_str(), request.uri().path());
        let asks = drives::asks(method, path);
        let asks = asks.filter(|holds| self.reads.translate || *holds == Holds::Container);
        let answers = drives::answers(method, path).filter(|_| self.reads.translate);
        let has_body = request.method() != Method::HEAD;
        let ours = request
            .headers()
            .contains_key(header::UPGRADE)
            .then(|| upgrade::on(&mut request));
        // The answer to it comes from here, once the engine asks for the rest.
        request.headers_mut().remove(header::EXPECT);
        let mut warning = None;
        let request = match asks {
            Some(holds) => {
                let (mut parts, body) = request.into_parts();
                let body = match read(body).await {
                    Ok(Either::Right(body)) => {
                        let body = self.look(body, holds).await?;
                        warning = self.warning(&body, holds);
                        sized(&mut parts.headers, &body);
                        whole(body)
                    }
                    Ok(Either::Left(more)) => Either::Left(more),
                    Err(error) => return Err((StatusCode::BAD_REQUEST, error.to_string())),
                };
                Request::from_parts(parts, body)
            }
            None => request.map(|body| Either::Left(body.into())),
        };
        let request = request.map(|body| Asked {
            body,
            _asking: asking,
        });
        let mut response = {
            let mut sender = self.sender.lock().await;
            sender.ready().await.map_err(gone)?;
            sender.send_request(request).await.map_err(gone)?
        };
        if response.status() == StatusCode::SWITCHING_PROTOCOLS
            && let Some(ours) = ours
        {
            let theirs = upgrade::on(&mut response);
            let after = tokio::spawn(async move {
                if let (Ok(ours), Ok(theirs)) = tokio::join!(ours, theirs) {
                    hidecore_stream::join(TokioIo::new(ours), TokioIo::new(theirs)).await;
                }
            });
            *self.after.lock().expect("never poisoned") = Some(after);
        }
        if has_body && is_the_last(&response) {
            // Or the client would ask the next on a connection that nobody is behind.
            let close = HeaderValue::from_static("close");
            response.headers_mut().insert(header::CONNECTION, close);
        }
        if !response.status().is_success() || answers.is_none() && warning.is_none() {
            return Ok(response.map(|body| Either::Left(body.into())));
        }
        let (mut parts, body) = response.into_parts();
        let mut body = body.collect().await.map_err(gone)?.to_bytes();
        if let Some(holds) = answers {
            body = translate(body, holds, drives::translate_answer);
        }
        if let Some(warning) = warning {
            body = change(body, |answer| owners::add(answer, &warning));
        }
        sized(&mut parts.headers, &body);
        Ok(Response::from_parts(parts, whole(body)))
    }

    /// What to say of the container that the body of a request is for.
    fn warning(&self, body: &Bytes, holds: Holds) -> Option<String> {
        if !self.reads.translate || holds != Holds::Container {
            return None;
        }
        let request = serde_json::from_slice(body).ok()?;
        owners::warning(&request, &self.reads.fast)
    }

    /// The body of a request as the engine is to have it, unless it is refused.
    async fn look(&self, body: Bytes, holds: Holds) -> Result<Bytes, (StatusCode, String)> {
        let body = if self.reads.translate {
            self.name(translate(body, holds, drives::translate_request), holds)
                .await
        } else {
            body
        };
        if let (Holds::Container, Some(refuse)) = (holds, &self.reads.refuse) {
            let folders: Vec<_> = match serde_json::from_slice::<Value>(&body) {
                Ok(value) => drives::bound(&value).into_iter().map(Into::into).collect(),
                Err(_) => Vec::new(),
            };
            if !folders.is_empty()
                && let Some(why) = refuse(folders).await
            {
                return Err((StatusCode::BAD_REQUEST, why));
            }
        }
        Ok(body)
    }

    async fn name(&self, body: Bytes, holds: Holds) -> Bytes {
        let Some(name) = self.reads.name.clone() else {
            return body;
        };
        let as_it_is = body.clone();
        // The folders may be on a disk that has to wake up.
        let named = tokio::task::spawn_blocking(move || {
            translate(body, holds, |body, holds| {
                drives::rename(body, holds, &*name)
            })
        });
        named.await.unwrap_or(as_it_is)
    }
}

/// All of a body, or one that is longer than is looked at, to go on from its beginning.
async fn read(mut body: Incoming) -> Result<Either<Begun, Bytes>, hyper::Error> {
    let mut read = Vec::new();
    while let Some(frame) = body.frame().await {
        if let Ok(piece) = frame?.into_data() {
            read.extend_from_slice(&piece);
        }
        if read.len() > LONGEST {
            let read = Some(read.into());
            return Ok(Either::Left(Begun { read, rest: body }));
        }
    }
    Ok(Either::Right(read.into()))
}

impl hyper::body::Body for Asked {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        let frame = Pin::new(&mut self.body).poll_frame(context);
        frame.map_err(|error| *error.downcast().expect("the other kind has none"))
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

/// A body of which some was read.
pub struct Begun {
    read: Option<Bytes>,
    rest: Incoming,
}

impl From<Incoming> for Begun {
    fn from(rest: Incoming) -> Self {
        Self { read: None, rest }
    }
}

impl hyper::body::Body for Begun {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        match self.read.take() {
            Some(read) => Poll::Ready(Some(Ok(Frame::data(read)))),
            None => Pin::new(&mut self.rest).poll_frame(context),
        }
    }

    fn is_end_stream(&self) -> bool {
        self.read.is_none() && self.rest.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        let read = self.read.as_ref().map_or(0, Bytes::len) as u64;
        let rest = self.rest.size_hint();
        let mut size = SizeHint::new();
        size.set_lower(rest.lower() + read);
        if let Some(upper) = rest.upper() {
            size.set_upper(upper + read);
        }
        size
    }
}

/// The body translated, or the same bytes where there is nothing to.
fn translate(body: Bytes, holds: Holds, how: impl Fn(&mut Value, Holds) -> bool) -> Bytes {
    change(body, |value| how(value, holds))
}

/// The body changed, or the same bytes where `how` says that it did nothing.
fn change(body: Bytes, how: impl FnOnce(&mut Value) -> bool) -> Bytes {
    // What is no JSON the engine says better.
    let Ok(mut value) = serde_json::from_slice(&body) else {
        return body;
    };
    if how(&mut value) {
        value.to_string().into()
    } else {
        body
    }
}

fn whole(body: impl Into<Bytes>) -> Body {
    Either::Right(Full::new(body.into()))
}

/// Says how long the body is now.
fn sized(headers: &mut HeaderMap, body: &Bytes) {
    headers.remove(header::TRANSFER_ENCODING);
    headers.insert(header::CONTENT_LENGTH, body.len().into());
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncWriteExt, DuplexStream, duplex};
    use tokio::time::timeout;

    use super::*;

    const SOON: Duration = Duration::from_secs(10);

    /// A client's end, and the one that the engine has.
    fn between() -> (DuplexStream, DuplexStream) {
        let (client, ours) = duplex(1 << 16);
        let (theirs, engine) = duplex(1 << 16);
        // As on Windows, where the share is by its name in small letters.
        let name: Name = Arc::new(|path| (path == "/mnt/c/SHOP").then(|| "/mnt/c/shop".into()));
        let reads = Reads {
            translate: true,
            name: Some(name),
            refuse: None,
            fast: Arc::new(["/mnt/c/shop/fast".to_owned()]),
        };
        tokio::spawn(carry(ours, theirs, reads));
        (client, engine)
    }

    async fn says(stream: &mut DuplexStream, text: &str) {
        stream.write_all(text.as_bytes()).await.unwrap();
    }

    /// Reads until `end` came, or the stream's own end where it is empty.
    async fn hears(stream: &mut DuplexStream, end: &str) -> String {
        let mut heard = Vec::new();
        while end.is_empty() || !heard.ends_with(end.as_bytes()) {
            let read = timeout(SOON, stream.read_buf(&mut heard)).await;
            if read.expect("nothing more came").unwrap() == 0 {
                assert_eq!(end, "", "it ended at {:?}", String::from_utf8_lossy(&heard));
                break;
            }
        }
        String::from_utf8(heard).unwrap()
    }

    #[tokio::test]
    async fn paths_there_and_back_over_one_connection() {
        let (mut client, mut engine) = between();
        let body = r#"{"HostConfig":{"Binds":["C:\\SHOP:/app"]}}"#;
        let ask = format!(
            "POST /v1.52/containers/create?name=web HTTP/1.1\r\nHost: docker\r\n\
             X-Registry-Auth: e30=\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        says(&mut client, &ask).await;
        let asked = hears(&mut engine, "}}").await;
        assert!(asked.starts_with("POST /v1.52/containers/create?name=web HTTP/1.1\r\n"));
        assert!(asked.contains("X-Registry-Auth: e30=\r\n"), "{asked}");
        let body = r#"{"HostConfig":{"Binds":["/mnt/c/shop:/app"]}}"#;
        assert!(asked.ends_with(&format!("\r\n\r\n{body}")), "{asked}");
        assert!(
            asked
                .to_lowercase()
                .contains(&format!("content-length: {}\r\n", body.len()))
        );
        says(
            &mut engine,
            "HTTP/1.1 201 Created\r\nContent-Length: 10\r\n\r\n{\"Id\":\"a\"}",
        )
        .await;
        assert!(
            hears(&mut client, "}")
                .await
                .starts_with("HTTP/1.1 201 Created\r\n")
        );

        says(
            &mut client,
            "GET /containers/web/json HTTP/1.1\r\nHost: docker\r\n\r\n",
        )
        .await;
        hears(&mut engine, "\r\n\r\n").await;
        let body = r#"{"Mounts":[{"Type":"bind","Source":"/mnt/c/shop"}]}"#;
        let answer = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
            body.len()
        );
        says(&mut engine, &answer).await;
        let answered = hears(&mut client, "}]}").await;
        let (_, body) = answered.split_once("\r\n\r\n").unwrap();
        // The order of the keys is nobody's to count on.
        let body: Value = serde_json::from_str(body).unwrap();
        let mount = serde_json::json!({ "Type": "bind", "Source": r"C:\shop" });
        assert_eq!(body, serde_json::json!({ "Mounts": [mount] }));
        assert!(!answered.to_lowercase().contains("chunked"));
    }

    /// The status line and headers of an answer, and its body, which is as long as they say.
    async fn answered(client: &mut DuplexStream) -> (String, String) {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let read = timeout(SOON, client.read_u8()).await;
            head.push(read.expect("nothing more came").unwrap());
        }
        let head = String::from_utf8(head).unwrap().to_lowercase();
        assert!(!head.contains("transfer-encoding"), "{head}");
        let length = head.split("content-length: ").nth(1).unwrap();
        let length = length.split("\r\n").next().unwrap().parse().unwrap();
        let mut body = vec![0; length];
        let read = timeout(SOON, client.read_exact(&mut body)).await;
        read.expect("it is not as long as it says").unwrap();
        (head, String::from_utf8(body).unwrap())
    }

    #[tokio::test]
    async fn a_database_that_would_have_no_owner() {
        let (mut client, mut engine) = between();
        let bind = r#"{"HostConfig":{"Binds":["C:\\shop\\data:/var/lib/postgresql"]}}"#;
        let fast = bind.replace("data:", "fast:");
        let volume = r#"{"HostConfig":{"Binds":["data:/var/lib/postgresql"]}}"#;
        let warns = |body: &str| {
            let body: Value = serde_json::from_str(body).unwrap();
            let warnings = body["Warnings"].as_array().unwrap();
            let warning = warnings.last().unwrap().as_str().unwrap();
            assert!(warning.contains(r"C:\shop\data"), "{warning}");
            assert_eq!(body["Id"], "a");
            warnings.len()
        };
        // All over one connection, so each answer has to be as long as it says.
        for (warnings, count) in [("null", 1), ("[]", 1), (r#"["other"]"#, 2)] {
            says(&mut client, &create(bind)).await;
            hears(&mut engine, "]}}").await;
            let body = format!(r#"{{"Id":"a","Warnings":{warnings}}}"#);
            let length = body.len();
            let head = "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\n";
            says(
                &mut engine,
                &format!("{head}Content-Length: {length}\r\n\r\n{body}"),
            )
            .await;
            let (head, body) = answered(&mut client).await;
            assert!(head.starts_with("http/1.1 201 "), "{head}");
            assert!(
                head.contains("content-type: application/json\r\n"),
                "{head}"
            );
            assert_eq!(warns(&body), count);
        }
        says(&mut client, &create(bind)).await;
        hears(&mut engine, "]}}").await;
        let head = "HTTP/1.1 201 Created\r\nTransfer-Encoding: chunked\r\n\r\n";
        let pieces = "8\r\n{\"Id\":\"a\r\n11\r\n\",\"Warnings\":null\r\n1\r\n}\r\n0\r\n\r\n";
        says(&mut engine, &format!("{head}{pieces}")).await;
        assert_eq!(warns(&answered(&mut client).await.1), 1);
        // What is not as expected goes on byte for byte, and so does all without such a folder.
        let made = r#"{"Warnings": [], "Id":"a"}"#;
        for (ask, status, body) in [
            (bind, "201 Created", r#"{"Id": "a"}"#),
            (bind, "201 Created", r#"{"Id": "a", "Warnings": "x"}"#),
            (bind, "201 Created", "{no}"),
            (bind, "201 Created", ""),
            (
                bind,
                "409 Conflict",
                r#"{ "message": "the name is taken" }"#,
            ),
            (&*fast, "201 Created", made),
            (volume, "201 Created", made),
        ] {
            says(&mut client, &create(ask)).await;
            hears(&mut engine, "]}}").await;
            let length = body.len();
            let answer = format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\n\r\n{body}");
            says(&mut engine, &answer).await;
            let (head, heard) = answered(&mut client).await;
            assert!(head.contains(&status.to_lowercase()), "{head}");
            assert_eq!(heard, body);
        }
    }

    #[tokio::test]
    async fn what_is_wrong_the_engine_says() {
        let (mut client, mut engine) = between();
        let ask =
            "POST /containers/create HTTP/1.1\r\nHost: docker\r\nContent-Length: 4\r\n\r\n{no}";
        says(&mut client, ask).await;
        assert!(
            hears(&mut engine, "{no}")
                .await
                .starts_with("POST /containers/create")
        );
        drop(engine);
        let answer = hears(&mut client, "}").await;
        assert!(answer.starts_with("HTTP/1.1 502 "), "{answer}");
        let why = r#"{"message":"hideCore: the engine stopped before it had answered"}"#;
        assert!(answer.contains(why), "{answer}");
    }

    #[tokio::test]
    async fn an_attached_terminal_and_the_end_of_its_input() {
        let (mut client, mut engine) = between();
        let ask = "POST /containers/web/attach?stdin=1&stream=1 HTTP/1.1\r\nHost: docker\r\n\
                   Connection: Upgrade\r\nUpgrade: tcp\r\n\r\n";
        says(&mut client, ask).await;
        let asked = hears(&mut engine, "\r\n\r\n").await.to_lowercase();
        assert!(asked.contains("upgrade: tcp\r\n"), "{asked}");
        // With the first of what comes after right behind.
        says(
            &mut engine,
            "HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\nready",
        )
        .await;
        let answer = hears(&mut client, "ready").await;
        assert!(answer.starts_with("HTTP/1.1 101 "), "{answer}");
        says(&mut client, "all of it").await;
        client.shutdown().await.unwrap();
        assert_eq!(hears(&mut engine, "").await, "all of it");
        // The answer comes after the end of the input.
        says(&mut engine, "9 bytes").await;
        drop(engine);
        assert_eq!(hears(&mut client, "").await, "9 bytes");
    }

    #[tokio::test]
    async fn an_answer_that_ends_the_connection_says_so() {
        // As `attach` is answered to a client that asks for no upgrade.
        let (mut client, mut engine) = between();
        let ask = "POST /containers/web/attach?stdout=1&stream=1 HTTP/1.1\r\nHost: docker\r\n\r\n";
        says(&mut client, ask).await;
        hears(&mut engine, "\r\n\r\n").await;
        says(&mut engine, "HTTP/1.1 200 OK\r\n\r\nout").await;
        drop(engine);
        let answer = hears(&mut client, "").await.to_lowercase();
        assert!(answer.contains("connection: close\r\n"), "{answer}");
        assert!(answer.contains("out"), "{answer}");

        // After any other the client asks again, also after one that has nothing to say.
        let (mut client, mut engine) = between();
        for (method, answer) in [
            ("GET", "200 OK\r\nContent-Length: 0"),
            ("GET", "200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0"),
            ("POST", "204 No Content\r\nServer: Docker"),
            ("HEAD", "200 OK\r\nServer: Docker"),
        ] {
            let ask = format!("{method} /_ping HTTP/1.1\r\nHost: docker\r\n\r\n");
            says(&mut client, &ask).await;
            hears(&mut engine, "\r\n\r\n").await;
            says(&mut engine, &format!("HTTP/1.1 {answer}\r\n\r\n")).await;
            let heard = hears(&mut client, "\r\n\r\n").await.to_lowercase();
            assert!(!heard.contains("connection: close"), "{heard}");
        }
    }

    #[tokio::test]
    async fn who_leaves_lets_the_engine_go() {
        let (mut client, mut engine) = between();
        says(&mut client, "GET /events HTTP/1.1\r\nHost: docker\r\n\r\n").await;
        hears(&mut engine, "\r\n\r\n").await;
        says(
            &mut engine,
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n",
        )
        .await;
        // Each piece at once, though more is to come.
        hears(&mut client, "{}\r\n").await;
        drop(client);
        assert_eq!(hears(&mut engine, "").await, "");
    }

    #[tokio::test]
    async fn who_only_ends_its_side_gets_the_answer() {
        for length in [0, 10, 100_000] {
            let (mut client, mut engine) = between();
            let ask = format!(
                "POST /build HTTP/1.1\r\nHost: docker\r\nContent-Length: {length}\r\n\r\n{}",
                "x".repeat(length)
            );
            let asked = tokio::spawn(async move {
                says(&mut client, &ask).await;
                client.shutdown().await.unwrap();
                client
            });
            // The engine hears of the end, and only after all of the request.
            let heard = hears(&mut engine, "").await;
            assert!(heard.ends_with(&"x".repeat(length)) && heard.len() > length);
            let mut client = asked.await.unwrap();
            says(
                &mut engine,
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
            )
            .await;
            assert!(hears(&mut client, "").await.ends_with("\r\n\r\nok"));
        }
    }

    #[tokio::test]
    async fn http_2_goes_through_unread() {
        let (mut client, mut engine) = between();
        let preface = "PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
        says(&mut client, preface).await;
        assert_eq!(hears(&mut engine, preface).await, preface);
        drop(client);
        assert_eq!(hears(&mut engine, "").await, "");
        // One that says nothing.
        let (client, mut engine) = between();
        drop(client);
        assert_eq!(hears(&mut engine, "").await, "");
    }

    /// As between a client and an engine with the same paths, where `/srv/code` is refused.
    fn on_one_computer() -> (DuplexStream, DuplexStream) {
        let (client, ours) = duplex(1 << 16);
        let (theirs, engine) = duplex(1 << 16);
        let refuse: Refuse = Arc::new(|folders| {
            let refused = folders.contains(&"/srv/code".to_owned());
            Box::pin(async move { refused.then(|| "it is not shared".to_owned()) })
        });
        let reads = Reads {
            translate: false,
            name: None,
            refuse: Some(refuse),
            fast: Arc::default(),
        };
        tokio::spawn(carry(ours, theirs, reads));
        (client, engine)
    }

    fn create(body: &str) -> String {
        let length = body.len();
        format!(
            "POST /v1.52/containers/create HTTP/1.1\r\nHost: docker\r\n\
             Content-Length: {length}\r\n\r\n{body}"
        )
    }

    #[tokio::test]
    async fn a_refused_container_and_the_next_request() {
        let (mut client, mut engine) = on_one_computer();
        // As a client writes it, with what nobody but Docker knows.
        let body = r#"{ "HostConfig": {"Binds": ["/srv/code:/app"]}, "New": 1 }"#;
        says(&mut client, &create(body)).await;
        let answer = hears(&mut client, "}").await;
        assert!(answer.starts_with("HTTP/1.1 400 "), "{answer}");
        assert!(answer.contains(r#"{"message":"hideCore: it is not shared"}"#));
        // The connection goes on, and the engine heard nothing of it.
        let body = body.replace("/srv/code", "/srv/other");
        says(&mut client, &create(&body)).await;
        let asked = hears(&mut engine, "}").await;
        assert!(asked.starts_with("POST ") && asked.ends_with("\"New\": 1 }"));
        assert!(asked.ends_with(&body), "byte for byte: {asked}");
    }

    #[tokio::test]
    async fn one_too_long_to_look_at_goes_on_whole() {
        let (mut client, mut engine) = on_one_computer();
        let length = LONGEST + 100_000;
        let ask = format!(
            "POST /containers/create HTTP/1.1\r\nHost: docker\r\nContent-Length: {length}\r\n\r\n"
        );
        let writer = tokio::spawn(async move {
            client.write_all(ask.as_bytes()).await.unwrap();
            client.write_all(&vec![b'x'; length]).await.unwrap();
            client
        });
        let mut heard = Vec::new();
        while heard.iter().filter(|byte| **byte == b'x').count() < length {
            let read = timeout(SOON, engine.read_buf(&mut heard)).await;
            assert_ne!(read.expect("nothing more came").unwrap(), 0);
        }
        writer.await.unwrap();
    }

    #[tokio::test]
    async fn who_leaves_in_the_middle_makes_nothing() {
        let (mut client, mut engine) = on_one_computer();
        let whole = create(r#"{"HostConfig":{}}"#);
        says(&mut client, &whole[..whole.len() - 4]).await;
        drop(client);
        assert_eq!(hears(&mut engine, "").await, "");
    }

    #[tokio::test]
    async fn a_large_upload_goes_through_as_it_comes() {
        let (mut client, mut engine) = on_one_computer();
        let ask =
            "POST /images/load HTTP/1.1\r\nHost: docker\r\nTransfer-Encoding: chunked\r\n\r\n";
        says(&mut client, ask).await;
        hears(&mut engine, "\r\n\r\n").await;
        // The engine has the first piece before there is a second.
        for piece in ["one", "two"] {
            says(&mut client, &format!("3\r\n{piece}\r\n")).await;
            hears(&mut engine, &format!("{piece}\r\n")).await;
        }
        says(&mut client, "0\r\n\r\n").await;
        hears(&mut engine, "0\r\n\r\n").await;
        says(
            &mut engine,
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
        )
        .await;
        hears(&mut client, "ok").await;
    }

    #[tokio::test]
    async fn an_answer_without_its_body_keeps_its_length() {
        let (mut client, mut engine) = on_one_computer();
        let ask = "HEAD /containers/a/archive?path=/x HTTP/1.1\r\nHost: docker\r\n\r\n";
        for _ in 0..2 {
            says(&mut client, ask).await;
            hears(&mut engine, "\r\n\r\n").await;
            let answer = "HTTP/1.1 200 OK\r\nX-Docker-Container-Path-Stat: e30=\r\n\
                          Content-Length: 7\r\n\r\n";
            says(&mut engine, answer).await;
            let heard = hears(&mut client, "\r\n\r\n").await.to_lowercase();
            assert!(heard.contains("content-length: 7\r\n"), "{heard}");
        }
    }
}
