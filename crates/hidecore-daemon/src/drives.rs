//! Docker's API with the paths of this computer in it and those of the engine behind it,
//! where the two differ: on Windows (ADR 0033, 5). What is translated, and how, is in
//! [`hidecore_core::drives`].
//!
//! Each connection of a client has one to the engine, as without this. A request or an
//! answer that has nothing to translate goes through as it comes, piece by piece, and a
//! connection that both sides turn into something else, as `attach` and `exec` do, is
//! theirs from then on.

use std::convert::Infallible;
use std::io;
use std::sync::{Arc, Mutex};

use hidecore_core::drives::{self, Holds};
use http_body_util::{BodyExt, Either, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::client::conn::http1::SendRequest;
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode, upgrade};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::task::JoinHandle;

use crate::ports;

/// The most of a request that is read to translate it: far more than a container takes.
const LONGEST: usize = 16 << 20;

/// What HTTP/2 begins with. Docker's tools speak it only inside of a connection that they
/// turned into one, but another client may at once.
const HTTP_2: &[u8] = b"PRI ";

type Body = Either<Incoming, Full<Bytes>>;

/// Carries a client's connection to the engine's, until both are done.
pub async fn carry(
    mut client: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    mut engine: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
) -> io::Result<()> {
    let mut early = Vec::new();
    while early.len() < HTTP_2.len() && HTTP_2.starts_with(&early) {
        if client.read_buf(&mut early).await? == 0 {
            return Ok(());
        }
    }
    let is_http_2 = early.starts_with(HTTP_2);
    let mut client = ports::with_early(early, client);
    if is_http_2 {
        // There is no way to it, but it need not fail for that.
        return tokio::io::copy_bidirectional(&mut client, &mut engine)
            .await
            .map(drop);
    }
    let (sender, connection) = hyper::client::conn::http1::Builder::new()
        .preserve_header_case(true)
        .handshake(TokioIo::new(engine))
        .await
        .map_err(io::Error::other)?;
    let connection = tokio::spawn(connection.with_upgrades());
    let engine = Arc::new(Through {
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
    let _ = hyper::server::conn::http1::Builder::new()
        .preserve_header_case(true)
        .serve_connection(TokioIo::new(client), service)
        .with_upgrades()
        .await;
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

struct Through {
    sender: tokio::sync::Mutex<SendRequest<Body>>,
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
        let gone = |error: hyper::Error| (StatusCode::BAD_GATEWAY, error.to_string());
        let (method, path) = (request.method().as_str(), request.uri().path());
        let (asks, answers) = (drives::asks(method, path), drives::answers(method, path));
        let ours = request
            .headers()
            .contains_key(header::UPGRADE)
            .then(|| upgrade::on(&mut request));
        // The answer to it comes from here, once the engine asks for the rest.
        request.headers_mut().remove(header::EXPECT);
        let request = match asks {
            Some(holds) => {
                let (mut parts, body) = request.into_parts();
                let body = Limited::new(body, LONGEST).collect().await;
                let body = body.map_err(|error| (StatusCode::BAD_REQUEST, error.to_string()))?;
                let body = translate(body.to_bytes(), holds, drives::translate_request);
                sized(&mut parts.headers, &body);
                Request::from_parts(parts, whole(body))
            }
            None => request.map(Either::Left),
        };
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
                    let (mut ours, mut theirs) = (TokioIo::new(ours), TokioIo::new(theirs));
                    let _ = tokio::io::copy_bidirectional(&mut ours, &mut theirs).await;
                }
            });
            *self.after.lock().expect("never poisoned") = Some(after);
        }
        match answers.filter(|_| response.status().is_success()) {
            Some(holds) => {
                let (mut parts, body) = response.into_parts();
                let body = body.collect().await.map_err(gone)?.to_bytes();
                let body = translate(body, holds, drives::translate_answer);
                sized(&mut parts.headers, &body);
                Ok(Response::from_parts(parts, whole(body)))
            }
            None => Ok(response.map(Either::Left)),
        }
    }
}

/// The body translated, or the same bytes where there is nothing to.
fn translate(body: Bytes, holds: Holds, how: fn(&mut Value, Holds) -> bool) -> Bytes {
    // What is no JSON the engine says better.
    let Ok(mut value) = serde_json::from_slice(&body) else {
        return body;
    };
    if how(&mut value, holds) {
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
        tokio::spawn(carry(ours, theirs));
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
        let body = r#"{"HostConfig":{"Binds":["C:\\shop:/app"]}}"#;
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
        assert!(answer.contains(r#"{"message":"hideCore: "#), "{answer}");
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
}
