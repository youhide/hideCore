//! The Docker socket: each client connection becomes a stream to the engine
//! in the guest's docker environment, byte for byte, hijacked connections
//! (`attach`, `exec`) and upgrades included.
//!
//! A connection wakes the VM when it is stopped, and counts as activity while
//! it is open. Those of the second socket ([`watch`]) do neither.

use std::io;
use std::sync::Arc;

use hidecore_core::guest::{STREAM_PORT, StreamTarget};
use hidecore_core::model::EngineState;
use hidecore_core::protocol::encode;
use tokio::io::AsyncWriteExt;
use tokio::net::{UnixListener, UnixStream};

use crate::engine::{Backend, Engine};

pub async fn serve<B: Backend>(listener: UnixListener, engine: Arc<Engine<B>>) {
    loop {
        match listener.accept().await {
            Ok((client, _)) => {
                let engine = engine.clone();
                tokio::spawn(async move {
                    if let Err(error) = forward(client, &engine).await {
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
pub async fn watch<B: Backend>(listener: UnixListener, engine: Arc<Engine<B>>) {
    loop {
        match listener.accept().await {
            Ok((client, _)) => {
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

async fn forward<B: Backend>(client: UnixStream, engine: &Arc<Engine<B>>) -> io::Result<()> {
    let _activity = engine.activity();
    let guest = engine.connect(STREAM_PORT).await?;
    carry(client, guest).await
}

/// Closes at once unless the VM runs, and when it stops. A freeze leaves the
/// connection as it is.
async fn observe<B: Backend>(client: UnixStream, engine: &Arc<Engine<B>>) -> io::Result<()> {
    let mut state = engine.state();
    let Some(guest) = engine.connect_running(STREAM_PORT).await? else {
        return Ok(());
    };
    tokio::select! {
        result = carry(client, guest) => match result {
            // The guest went away while it powered off.
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(()),
            result => result,
        },
        _ = state.wait_for(|state| *state == EngineState::Stopped) => Ok(()),
    }
}

async fn carry(client: UnixStream, mut guest: UnixStream) -> io::Result<()> {
    guest
        .write_all(&encode(&StreamTarget::Docker).map_err(io::Error::other)?)
        .await?;
    match hidecore_stream::relay(client, guest).await {
        Ok(()) => Ok(()),
        // A client that goes away mid-answer is not the daemon's problem.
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

#[cfg(test)]
mod tests {
    use tokio::io::AsyncReadExt;

    use super::*;
    use crate::engine::tests::FakeBackend;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_wakes_the_engine_and_talks_to_docker() {
        let dir = std::env::temp_dir().join(format!("hidecored-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("makes a folder");
        let socket = dir.join("docker.sock");
        let _ = std::fs::remove_file(&socket);
        let backend = Arc::new(FakeBackend::default());
        let engine = Engine::new(backend.clone());
        tokio::spawn(serve(
            UnixListener::bind(&socket).expect("binds"),
            engine.clone(),
        ));

        let mut client = UnixStream::connect(&socket).await.expect("connects");
        client
            .write_all(b"GET /_ping HTTP/1.1\r\n\r\n")
            .await
            .expect("writes");
        let mut echoed = [0; 23];
        client.read_exact(&mut echoed).await.expect("reads");
        assert_eq!(&echoed, b"GET /_ping HTTP/1.1\r\n\r\n");
        assert_eq!(
            engine.status().state,
            hidecore_core::model::EngineState::Running
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn ping(stream: &mut UnixStream) {
        stream.write_all(b"ping").await.expect("writes");
        let mut echoed = [0; 4];
        stream.read_exact(&mut echoed).await.expect("reads");
        assert_eq!(&echoed, b"ping");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_watcher_neither_starts_nor_keeps_the_engine() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        let connect = || {
            let (client, server) = UnixStream::pair().expect("a pair");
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
