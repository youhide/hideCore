//! The Docker socket: each client connection becomes a stream to the engine
//! in the guest's docker environment, hijacked connections (`attach`, `exec`)
//! and upgrades included. What is read of it on its way is in [`crate::api`].
//!
//! A connection wakes the VM when it is stopped, and counts as activity while
//! it is open. Those of the second socket ([`watch`]) do neither.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use hidecore_core::guest::{STREAM_PORT, StreamTarget};
use hidecore_core::model::EngineState;
use hidecore_core::protocol::encode;
use hidecore_platform::ipc::{Listener, Stream};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};

use crate::api::{self, Reads};
use crate::engine::{Backend, Engine};

pub async fn serve<B: Backend>(mut listener: Listener, engine: Arc<Engine<B>>, reads: Reads) {
    loop {
        match listener.accept().await {
            Ok(client) => {
                let (engine, reads) = (engine.clone(), reads.clone());
                tokio::spawn(async move {
                    if let Err(error) = forward(client, &engine, reads).await {
                        log!("docker connection: {error}");
                    }
                });
            }
            Err(error) => {
                log!("the Docker socket: {error}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

/// The socket of who only watches: the same API, for connections that must
/// not decide whether the VM runs.
pub async fn watch<B: Backend>(mut listener: Listener, engine: Arc<Engine<B>>) {
    loop {
        match listener.accept().await {
            Ok(client) => {
                let engine = engine.clone();
                tokio::spawn(async move {
                    if let Err(error) = observe(client, &engine).await {
                        log!("docker watch connection: {error}");
                    }
                });
            }
            Err(error) => {
                log!("the Docker watch socket: {error}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

async fn forward<B: Backend>(
    client: Stream,
    engine: &Arc<Engine<B>>,
    reads: Reads,
) -> io::Result<()> {
    let _activity = engine.activity();
    match engine.connect(STREAM_PORT).await {
        Ok(guest) => carry(client, guest, reads).await,
        Err(error) => {
            // One that only looked whether somebody listens needs no answer.
            let _ = refuse(client, &error).await;
            Err(error)
        }
    }
}

/// Answers in Docker's place with why there is no Docker, as Docker says its errors: a
/// connection that only ends is `EOF` to the user.
///
/// The connection stays for a moment. A client asks something small first, and its next
/// request on a new connection would have the engine try to start all over again.
async fn refuse(mut client: Stream, why: &io::Error) -> io::Result<()> {
    /// The most of one request that is looked at, and the longest wait for it.
    const HEAD: usize = 64 * 1024;
    const PATIENCE: Duration = Duration::from_secs(5);
    /// How long the same answer holds without a question.
    const HOLDS: Duration = Duration::from_secs(2);

    let message = format!("hideCore could not start its engine: {why}");
    let body = serde_json::json!({ "message": message }).to_string();
    let mut read = Vec::new();
    let mut patience = PATIENCE;
    loop {
        let end = loop {
            if let Some(end) = read.windows(4).position(|four| four == b"\r\n\r\n") {
                break end + 4;
            }
            let more = tokio::time::timeout(patience, client.read_buf(&mut read));
            match more.await {
                Ok(Ok(1..)) if read.len() <= HEAD => {}
                _ => return Ok(()),
            }
        };
        let head = String::from_utf8_lossy(&read[..end]).to_ascii_lowercase();
        if !head
            .lines()
            .next()
            .is_some_and(|line| line.ends_with(" http/1.1"))
        {
            return Ok(());
        }
        // What it sends besides is not looked at, so the next request is not found.
        let last = head.lines().any(|line| {
            line.starts_with("transfer-encoding:")
                || line.starts_with("upgrade:")
                || line
                    .strip_prefix("content-length:")
                    .is_some_and(|length| length.trim() != "0")
        });
        let answer = format!(
            "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n{}\r\n{}",
            body.len(),
            if last { "Connection: close\r\n" } else { "" },
            if head.starts_with("head ") { "" } else { &body },
        );
        client.write_all(answer.as_bytes()).await?;
        if last {
            client.shutdown().await?;
            // Closed on what it still sends, it might not get to read the answer.
            let mut nowhere = tokio::io::sink();
            let rest = tokio::io::copy(&mut client, &mut nowhere);
            let _ = tokio::time::timeout(HOLDS, rest).await;
            return Ok(());
        }
        read.drain(..end);
        patience = HOLDS;
    }
}

/// Closes at once unless the VM runs, and when it stops. A freeze leaves the
/// connection as it is.
async fn observe<B: Backend>(client: Stream, engine: &Arc<Engine<B>>) -> io::Result<()> {
    let mut state = engine.state();
    let Some(guest) = engine.connect_running(STREAM_PORT).await? else {
        return Ok(());
    };
    tokio::select! {
        result = carry(client, guest, Reads::default()) => match result {
            // The guest went away while it powered off.
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(()),
            result => result,
        },
        _ = state.wait_for(|state| *state == EngineState::Stopped) => Ok(()),
    }
}

async fn carry(client: Stream, mut guest: Stream, reads: Reads) -> io::Result<()> {
    guest
        .write_all(&encode(&StreamTarget::Docker).map_err(io::Error::other)?)
        .await?;
    if reads.translate || reads.refuse.is_some() {
        return relay(read(client, reads), guest).await;
    }
    relay(client, guest).await
}

async fn relay<C>(client: C, guest: Stream) -> io::Result<()>
where
    C: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    match hidecore_stream::relay(client, guest).await {
        Ok(()) => Ok(()),
        // A client that goes away mid-answer is not the daemon's problem. A tunnel that does
        // is, and has an error of another kind.
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

/// The client's connection as the engine is to see it.
fn read(client: Stream, reads: Reads) -> DuplexStream {
    /// On its way between the two.
    const BUFFER: usize = 64 * 1024;
    let (ours, engine) = tokio::io::duplex(BUFFER);
    tokio::spawn(async move {
        if let Err(error) = api::carry(client, engine, reads).await {
            log!("docker connection: {error}");
        }
    });
    ours
}

#[cfg(test)]
mod tests {
    use hidecore_core::paths::Paths;
    use hidecore_platform::ipc;

    use super::*;
    use crate::engine::tests::{FakeBackend, FakeMachine};

    /// The fake engine echoes, which is no answer to a request. Of HTTP/2, which this
    /// begins, nothing is read on Windows either.
    const HELLO: &[u8] = b"PRI * HTTP/2.0\r\n\r\n";

    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_wakes_the_engine_and_talks_to_docker() {
        let home = tempfile::tempdir().expect("a folder");
        let socket = Paths::for_home(home.path()).docker_socket;
        std::fs::create_dir_all(home.path().join(".hidecore/run")).expect("makes a folder");
        let backend = Arc::new(FakeBackend::default());
        let engine = Engine::new(backend.clone());
        tokio::spawn(serve(
            Listener::bind(&socket).expect("binds"),
            engine.clone(),
            Reads::default(),
        ));

        let mut client = ipc::connect(&socket).await.expect("connects");
        client.write_all(HELLO).await.expect("writes");
        let mut echoed = [0; HELLO.len()];
        client.read_exact(&mut echoed).await.expect("reads");
        assert_eq!(echoed, HELLO);
        // One way ends through all of it, and the end comes back.
        client.shutdown().await.expect("ends its way");
        assert_eq!(client.read(&mut echoed).await.expect("reads"), 0);
        assert_eq!(
            engine.status().state,
            hidecore_core::model::EngineState::Running
        );
    }

    /// An engine that does not start.
    struct Broken;

    impl Backend for Broken {
        type Machine = FakeMachine;

        fn boot(
            &self,
            _: &crate::engine::Waits,
            _: &std::sync::atomic::AtomicBool,
        ) -> io::Result<FakeMachine> {
            Err(io::Error::other("no \"mount\" here"))
        }
    }

    async fn asked(client: &mut Stream, request: &str) -> String {
        client.write_all(request.as_bytes()).await.expect("writes");
        let mut answer = Vec::new();
        let head = request.starts_with("HEAD");
        while !(answer.ends_with(b"}") || head && answer.ends_with(b"\r\n\r\n")) {
            assert_ne!(client.read_buf(&mut answer).await.expect("reads"), 0);
        }
        String::from_utf8(answer).expect("text")
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn who_asks_an_engine_that_does_not_start_hears_why() {
        let engine = Engine::new(Broken);
        let connect = || {
            let (client, server) = ipc::pair().expect("a pair");
            let engine = engine.clone();
            tokio::spawn(async move { forward(server, &engine, Reads::default()).await });
            client
        };
        let why = r#"{"message":"hideCore could not start its engine: no \"mount\" here"}"#;
        let mut client = connect();
        // As Docker's command line begins, and goes on with on the same connection.
        let answer = asked(&mut client, "HEAD /_ping HTTP/1.1\r\nHost: x\r\n\r\n").await;
        assert!(answer.starts_with("HTTP/1.1 500 "), "{answer}");
        assert!(answer.contains(&format!("Content-Length: {}\r\n", why.len())));
        let answer = asked(&mut client, "GET /v1.57/info HTTP/1.1\r\nHost: x\r\n\r\n").await;
        assert!(answer.ends_with(why), "{answer}");
        let create = "POST /v1.57/containers/create HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}";
        let answer = asked(&mut client, create).await;
        assert!(answer.contains("Connection: close\r\n"), "{answer}");
        assert!(answer.ends_with(why), "{answer}");
        assert_eq!(client.read(&mut [0; 8]).await.expect("reads"), 0);

        // It speaks something else, or nothing.
        let mut client = connect();
        client.write_all(HELLO).await.expect("writes");
        assert_eq!(client.read(&mut [0; 8]).await.expect("reads"), 0);
        drop(connect());
    }

    async fn ping(stream: &mut Stream) {
        stream.write_all(&HELLO[..4]).await.expect("writes");
        let mut echoed = [0; 4];
        stream.read_exact(&mut echoed).await.expect("reads");
        assert_eq!(echoed, HELLO[..4]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_watcher_neither_starts_nor_keeps_the_engine() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        let connect = || {
            let (client, server) = ipc::pair().expect("a pair");
            let engine = engine.clone();
            tokio::spawn(async move { observe(server, &engine).await });
            client
        };
        // Stopped: closed at once, and still stopped.
        let mut client = connect();
        assert_eq!(client.read(&mut [0; 8]).await.expect("reads"), 0);
        assert_eq!(engine.status().state, EngineState::Stopped);

        engine.machine().await.expect("boots");
        let mut client = connect();
        ping(&mut client).await;
        assert!(engine.quiet_for().is_some(), "watching is not use");
        engine.stop().await.expect("stops");
        assert_eq!(client.read(&mut [0; 8]).await.expect("reads"), 0);
    }
}
