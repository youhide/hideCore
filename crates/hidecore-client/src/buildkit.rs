//! Calls to BuildKit, the part of Docker that builds. It speaks gRPC: a
//! connection to the Docker socket is turned into HTTP/2, on which each call
//! sends one message and gets a stream of them.
//!
//! Only here the crate has an asynchronous runtime, because HTTP/2 needs
//! somebody to answer its pings and count its windows: one for each call, on
//! the thread that makes it, which waits as for any other answer.

use std::io;

use prost::Message;
use prost::bytes::{Buf, Bytes, BytesMut};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::docker::{Engine, Stopper};

/// BuildKit's messages, as in its `control.proto`: only the fields used here.
pub mod messages {
    use std::collections::HashMap;

    use prost::{Enumeration, Message};

    #[derive(Clone, PartialEq, Message)]
    pub struct Timestamp {
        #[prost(int64, tag = "1")]
        pub seconds: i64,
        #[prost(int32, tag = "2")]
        pub nanos: i32,
    }

    /// `google.rpc.Status`.
    #[derive(Clone, PartialEq, Message)]
    pub struct Failure {
        #[prost(int32, tag = "1")]
        pub code: i32,
        #[prost(string, tag = "2")]
        pub message: String,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct BuildHistoryRequest {
        #[prost(bool, tag = "1")]
        pub active_only: bool,
        #[prost(string, tag = "2")]
        pub reference: String,
        #[prost(bool, tag = "3")]
        pub early_exit: bool,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Enumeration)]
    #[repr(i32)]
    pub enum EventType {
        Started = 0,
        Complete = 1,
        Deleted = 2,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct BuildHistoryEvent {
        #[prost(enumeration = "EventType", tag = "1")]
        pub kind: i32,
        #[prost(message, optional, tag = "2")]
        pub record: Option<BuildHistoryRecord>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct BuildHistoryRecord {
        #[prost(string, tag = "1")]
        pub reference: String,
        #[prost(map = "string, string", tag = "3")]
        pub attributes: HashMap<String, String>,
        #[prost(message, repeated, tag = "4")]
        pub exporters: Vec<Exporter>,
        #[prost(message, optional, tag = "5")]
        pub error: Option<Failure>,
        #[prost(message, optional, tag = "6")]
        pub created_at: Option<Timestamp>,
        #[prost(message, optional, tag = "7")]
        pub completed_at: Option<Timestamp>,
        #[prost(map = "string, string", tag = "9")]
        pub exporter_response: HashMap<String, String>,
        #[prost(int32, tag = "15")]
        pub cached_steps: i32,
        #[prost(int32, tag = "16")]
        pub total_steps: i32,
        #[prost(int32, tag = "17")]
        pub completed_steps: i32,
        #[prost(int32, tag = "19")]
        pub warnings: i32,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct Exporter {
        #[prost(string, tag = "1")]
        pub kind: String,
        #[prost(map = "string, string", tag = "2")]
        pub attributes: HashMap<String, String>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct UpdateBuildHistoryRequest {
        #[prost(string, tag = "1")]
        pub reference: String,
        #[prost(bool, tag = "3")]
        pub delete: bool,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct UpdateBuildHistoryResponse {}

    #[derive(Clone, PartialEq, Message)]
    pub struct StatusRequest {
        #[prost(string, tag = "1")]
        pub reference: String,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct StatusResponse {
        #[prost(message, repeated, tag = "1")]
        pub steps: Vec<Vertex>,
        #[prost(message, repeated, tag = "3")]
        pub logs: Vec<VertexLog>,
    }

    /// A step of a build, each time it gets further.
    #[derive(Clone, PartialEq, Message)]
    pub struct Vertex {
        #[prost(string, tag = "1")]
        pub digest: String,
        #[prost(string, tag = "3")]
        pub name: String,
        #[prost(bool, tag = "4")]
        pub cached: bool,
        #[prost(message, optional, tag = "5")]
        pub started: Option<Timestamp>,
        #[prost(message, optional, tag = "6")]
        pub completed: Option<Timestamp>,
        #[prost(string, tag = "7")]
        pub error: String,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct VertexLog {
        #[prost(string, tag = "1")]
        pub vertex: String,
        #[prost(message, optional, tag = "2")]
        pub timestamp: Option<Timestamp>,
        /// 1 for output, 2 for errors.
        #[prost(int64, tag = "3")]
        pub stream: i64,
        #[prost(bytes = "vec", tag = "4")]
        pub text: Vec<u8>,
    }
}

/// Makes a call, and gives each message of the answer to `on` until it says
/// that this was enough. `open` gets what ends the call from another thread.
pub fn call<Answer: Message + Default>(
    engine: &Engine,
    method: &str,
    request: &impl Message,
    open: impl FnOnce(Stopper),
    on: impl FnMut(Answer) -> bool,
) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()?;
    let body = frame(request);
    runtime.block_on(async { exchange(connect(engine, open)?, method, body, on).await })
}

/// Turns a connection to Docker into one to BuildKit.
#[cfg(unix)]
fn connect(
    engine: &Engine,
    open: impl FnOnce(Stopper),
) -> io::Result<impl AsyncRead + AsyncWrite + Unpin + Send + 'static> {
    use tokio::io::AsyncReadExt;

    let (early, socket) = engine.upgrade("/grpc", "h2c")?;
    open(Stopper(socket.try_clone()?));
    socket.set_nonblocking(true)?;
    let (reader, writer) = tokio::io::split(tokio::net::UnixStream::from_std(socket)?);
    let reader = AsyncReadExt::chain(io::Cursor::new(early), reader);
    Ok(tokio::io::join(reader, writer))
}

/// There is nothing to connect to there yet: see `socket.rs`.
#[cfg(windows)]
fn connect(_: &Engine, _: impl FnOnce(Stopper)) -> io::Result<tokio::io::DuplexStream> {
    Err(io::ErrorKind::NotFound.into())
}

/// A message with the five bytes gRPC puts before each.
fn frame(message: &impl Message) -> Bytes {
    let mut frame = vec![0];
    frame.extend((message.encoded_len() as u32).to_be_bytes());
    message
        .encode(&mut frame)
        .expect("a vector takes what it is given");
    frame.into()
}

/// Takes the next whole message out of what came so far.
fn next_message<Answer: Message + Default>(came: &mut BytesMut) -> io::Result<Option<Answer>> {
    let Some(head) = came.first_chunk::<5>() else {
        return Ok(None);
    };
    let length = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if head[0] != 0 {
        return Err(io::Error::other("a compressed answer nobody asked for"));
    }
    if came.len() < 5 + length {
        return Ok(None);
    }
    came.advance(5);
    let message = came.split_to(length);
    Answer::decode(message).map(Some).map_err(io::Error::other)
}

async fn exchange<Answer: Message + Default>(
    connection: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    method: &str,
    body: Bytes,
    mut on: impl FnMut(Answer) -> bool,
) -> io::Result<()> {
    let (requests, connection) = h2::client::handshake(connection)
        .await
        .map_err(io::Error::other)?;
    // It lives as long as the runtime, which ends with the call.
    tokio::spawn(connection);
    let mut requests = requests.ready().await.map_err(io::Error::other)?;
    let request = http::Request::post(format!("http://docker/moby.buildkit.v1.Control/{method}"))
        .header("content-type", "application/grpc")
        .header("te", "trailers")
        .body(())
        .map_err(io::Error::other)?;
    let (answer, mut sending) = requests
        .send_request(request, false)
        .map_err(io::Error::other)?;
    sending.send_data(body, true).map_err(io::Error::other)?;

    let answer = answer.await.map_err(io::Error::other)?;
    if !answer.status().is_success() {
        return Err(io::Error::other(format!("BuildKit: {}", answer.status())));
    }
    // A failure without a body comes with the first headers.
    outcome(answer.headers())?;
    let mut answer = answer.into_body();
    let mut came = BytesMut::new();
    while let Some(data) = answer.data().await {
        let data = data.map_err(io::Error::other)?;
        came.extend_from_slice(&data);
        answer
            .flow_control()
            .release_capacity(data.len())
            .map_err(io::Error::other)?;
        while let Some(message) = next_message(&mut came)? {
            if !on(message) {
                return Ok(());
            }
        }
    }
    match answer.trailers().await.map_err(io::Error::other)? {
        Some(trailers) => outcome(&trailers),
        None => Err(io::ErrorKind::UnexpectedEof.into()),
    }
}

/// The end of a call, which gRPC writes in headers.
fn outcome(headers: &http::HeaderMap) -> io::Result<()> {
    const NOT_FOUND: &str = "5";
    let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    match text("grpc-status") {
        None | Some("0") => Ok(()),
        Some(status) => {
            let message = decoded(text("grpc-message").unwrap_or("it failed"));
            let kind = if status == NOT_FOUND {
                io::ErrorKind::NotFound
            } else {
                io::ErrorKind::Other
            };
            Err(io::Error::new(kind, message))
        }
    }
}

/// `%25` and the like, as gRPC writes what is not plain text.
fn decoded(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        let hex = after.get(..2).and_then(|hex| std::str::from_utf8(hex).ok());
        match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
            Some(byte) if *first == b'%' => {
                bytes.push(byte);
                rest = &after[2..];
            }
            _ => {
                bytes.push(*first);
                rest = after;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::messages::StatusRequest;
    use super::*;

    #[test]
    fn messages_come_in_any_pieces() {
        let one = |reference: &str| StatusRequest {
            reference: reference.into(),
        };
        let sent = [frame(&one("first")), frame(&one("")), frame(&one("third"))].concat();
        let mut came = BytesMut::new();
        let mut read = Vec::new();
        for byte in sent {
            came.extend_from_slice(&[byte]);
            while let Some(message) = next_message::<StatusRequest>(&mut came).unwrap() {
                read.push(message.reference);
            }
        }
        assert_eq!(read, ["first", "", "third"]);
        assert!(came.is_empty());
        came.extend_from_slice(&[1, 0, 0, 0, 0]);
        assert!(next_message::<StatusRequest>(&mut came).is_err());
    }

    #[test]
    fn failures_in_words() {
        let headers = |status: &'static str| {
            let mut headers = http::HeaderMap::new();
            headers.insert("grpc-status", http::HeaderValue::from_static(status));
            let message = http::HeaderValue::from_static("no ref: 100%25 %C3%A9 %zz");
            headers.insert("grpc-message", message);
            headers
        };
        assert!(outcome(&headers("0")).is_ok());
        assert!(outcome(&http::HeaderMap::new()).is_ok());
        let error = outcome(&headers("5")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(error.to_string(), "no ref: 100% é %zz");
        assert_eq!(
            outcome(&headers("2")).unwrap_err().kind(),
            io::ErrorKind::Other
        );
    }
}
