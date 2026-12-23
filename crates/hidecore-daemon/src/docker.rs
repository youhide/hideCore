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
use hidecore_platform::ipc::{Listener, Stream};
use tokio::io::AsyncWriteExt;

use crate::engine::{Backend, Engine};

pub async fn serve<B: Backend>(mut listener: Listener, engine: Arc<Engine<B>>) {
    loop {
        match listener.accept().await {
            Ok(client) => {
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

async fn forward<B: Backend>(client: Stream, engine: &Arc<Engine<B>>) -> io::Result<()> {
    let _activity = engine.activity();
    let guest = engine.connect(STREAM_PORT).await?;
    carry(client, guest).await
}

/// Closes at once unless the VM runs, and when it stops. A freeze leaves the
/// connection as it is.
async fn observe<B: Backend>(client: Stream, engine: &Arc<Engine<B>>) -> io::Result<()> {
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

async fn carry(client: Stream, mut guest: Stream) -> io::Result<()> {
    guest
        .write_all(&encode(&StreamTarget::Docker).map_err(io::Error::other)?)
        .await?;
    #[cfg(windows)]
    let client = translated(client);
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

/// The client's connection as the engine is to see it: with its own paths.
#[cfg(windows)]
fn translated(client: Stream) -> tokio::io::DuplexStream {
    /// On its way between the two.
    const BUFFER: usize = 64 * 1024;
    let (ours, engine) = tokio::io::duplex(BUFFER);
    tokio::spawn(async move {
        if let Err(error) = crate::drives::carry(client, engine).await {
            log!("docker connection: {error}");
        }
    });
    ours
}

#[cfg(test)]
mod tests {
    use hidecore_core::paths::Paths;
    use hidecore_platform::ipc;
    use tokio::io::AsyncReadExt;

    use super::*;
    use crate::engine::tests::FakeBackend;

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
