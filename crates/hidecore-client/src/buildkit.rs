//! Calls to BuildKit, the part of Docker that builds. It speaks gRPC: a
//! connection to the Docker socket is turned into HTTP/2, on which each call
//! sends one message and gets a stream of them.
//!
//! Only here the crate has an asynchronous runtime, because HTTP/2 needs
//! somebody to answer its pings and count its windows: one for each call, on
//! the thread that makes it, which waits as for any other answer.

use std::io;

use prost::Message;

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
        #[prost(message, optional, tag = "10")]
        pub result: Option<BuildResult>,
        #[prost(int32, tag = "15")]
        pub cached_steps: i32,
        #[prost(int32, tag = "16")]
        pub total_steps: i32,
        #[prost(int32, tag = "17")]
        pub completed_steps: i32,
        #[prost(int32, tag = "19")]
        pub warnings: i32,
    }

    /// What came of a build: its index, or its image alone.
    #[derive(Clone, PartialEq, Message)]
    pub struct BuildResult {
        #[prost(message, optional, tag = "1")]
        pub first: Option<Descriptor>,
        #[prost(map = "int64, message", tag = "3")]
        pub all: HashMap<i64, Descriptor>,
    }

    #[derive(Clone, PartialEq, Message)]
    pub struct Descriptor {
        #[prost(string, tag = "2")]
        pub digest: String,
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
    let path = format!("/moby.buildkit.v1.Control/{method}");
    runtime.block_on(async {
        hidecore_grpc::call(connect(engine, open)?, &path, &[], request, on).await
    })
}

/// Turns a connection to Docker into one to BuildKit.
#[cfg(unix)]
fn connect(
    engine: &Engine,
    open: impl FnOnce(Stopper),
) -> io::Result<impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static> {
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
