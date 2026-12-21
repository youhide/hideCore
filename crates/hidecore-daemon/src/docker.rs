//! The Docker socket: each client connection becomes a stream to the engine
//! in the guest's docker environment, byte for byte, hijacked connections
//! (`attach`, `exec`) and upgrades included.
//!
//! A connection wakes the VM when it is stopped, and counts as activity while
//! it is open. Rewriting container creation for hybrid storage, the one thing
//! that will need to read the HTTP, comes with that feature.

use std::io;
use std::sync::Arc;

use hidecore_core::guest::{STREAM_PORT, StreamTarget};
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

async fn forward<B: Backend>(mut client: UnixStream, engine: &Arc<Engine<B>>) -> io::Result<()> {
    let _activity = engine.activity();
    let mut guest = engine.connect(STREAM_PORT).await?;
    guest
        .write_all(&encode(&StreamTarget::Docker).map_err(io::Error::other)?)
        .await?;
    match tokio::io::copy_bidirectional(&mut client, &mut guest).await {
        Ok(_) => Ok(()),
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
}
