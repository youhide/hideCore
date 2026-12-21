//! The control socket: the CLI's and the app's way in ([`hidecore_core::protocol`]).

use std::io;
use std::sync::Arc;

use hidecore_core::protocol::{
    ClientMessage, FrameDecoder, PROTOCOL_VERSION, ServerMessage, encode,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

use crate::engine::{Backend, Engine};

pub async fn serve<B: Backend>(listener: UnixListener, engine: Arc<Engine<B>>) {
    loop {
        match listener.accept().await {
            Ok((client, _)) => {
                let engine = engine.clone();
                tokio::spawn(async move {
                    if let Err(error) = session(client, &engine).await {
                        log!("control connection: {error}");
                    }
                });
            }
            Err(error) => {
                log!("the control socket: {error}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

async fn session<B: Backend>(mut client: UnixStream, engine: &Arc<Engine<B>>) -> io::Result<()> {
    let mut decoder = FrameDecoder::new();
    let mut buffer = vec![0; 16 * 1024];
    let mut greeted = false;
    loop {
        let read = client.read(&mut buffer).await?;
        if read == 0 {
            return Ok(());
        }
        decoder.push(&buffer[..read]);
        while let Some(message) = decoder
            .next_message::<ClientMessage>()
            .map_err(io::Error::other)?
        {
            let reply = match message {
                ClientMessage::Hello { version, .. } if version == PROTOCOL_VERSION => {
                    greeted = true;
                    ServerMessage::Hello {
                        version: PROTOCOL_VERSION,
                        server: format!("hidecored {}", env!("CARGO_PKG_VERSION")),
                    }
                }
                ClientMessage::Hello { version, .. } => ServerMessage::Error {
                    message: format!(
                        "this client speaks protocol {version}, the daemon {PROTOCOL_VERSION}"
                    ),
                },
                _ if !greeted => ServerMessage::Error {
                    message: "say hello first".into(),
                },
                ClientMessage::Status => ServerMessage::Status(engine.status()),
                ClientMessage::Start => result(engine.machine().await.map(drop)),
                ClientMessage::Stop => result(engine.stop().await),
                ClientMessage::Watch => return watch(client, engine).await,
            };
            send(&mut client, &reply).await?;
        }
    }
}

/// The engine's status now and after each change, until the client leaves. A
/// client slow to read gets the latest state, not every one in between.
async fn watch<B: Backend>(mut client: UnixStream, engine: &Arc<Engine<B>>) -> io::Result<()> {
    let mut state = engine.state();
    let mut more = [0];
    loop {
        state.borrow_and_update();
        send(&mut client, &ServerMessage::Status(engine.status())).await?;
        tokio::select! {
            changed = state.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
            }
            // It has nothing more to say: this is it leaving.
            read = client.read(&mut more) => {
                return match read? {
                    0 => Ok(()),
                    _ => Err(io::Error::other("a request after watch")),
                };
            }
        }
    }
}

async fn send(client: &mut UnixStream, message: &ServerMessage) -> io::Result<()> {
    client
        .write_all(&encode(message).map_err(io::Error::other)?)
        .await
}

fn result(outcome: io::Result<()>) -> ServerMessage {
    match outcome {
        Ok(()) => ServerMessage::Done,
        Err(error) => ServerMessage::Error {
            message: error.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use hidecore_core::model::EngineState;

    use super::*;
    use crate::engine::tests::FakeBackend;

    async fn next(client: &mut UnixStream, decoder: &mut FrameDecoder) -> ServerMessage {
        let mut buffer = [0; 1024];
        loop {
            if let Some(message) = decoder.next_message().expect("decodes") {
                return message;
            }
            let read = client.read(&mut buffer).await.expect("reads");
            assert_ne!(read, 0, "closed");
            decoder.push(&buffer[..read]);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_watcher_hears_each_change() {
        let engine = Engine::new(Arc::new(FakeBackend::default()));
        let (mut client, server) = UnixStream::pair().expect("a pair");
        let session = tokio::spawn({
            let engine = engine.clone();
            async move { session(server, &engine).await }
        });
        for message in [
            ClientMessage::Hello {
                version: PROTOCOL_VERSION,
                client: "test".into(),
            },
            ClientMessage::Watch,
        ] {
            let frame = encode(&message).expect("encodes");
            client.write_all(&frame).await.expect("writes");
        }
        let mut decoder = FrameDecoder::new();
        assert!(matches!(
            next(&mut client, &mut decoder).await,
            ServerMessage::Hello { .. }
        ));
        for (change, expected) in [
            (None, EngineState::Stopped),
            (Some(true), EngineState::Running),
            (Some(false), EngineState::Stopped),
        ] {
            match change {
                Some(true) => drop(engine.machine().await.expect("boots")),
                Some(false) => engine.stop().await.expect("stops"),
                None => {}
            }
            // States on the way may or may not be seen.
            while next(&mut client, &mut decoder).await != ServerMessage::Status(engine.status()) {}
            assert_eq!(engine.status().state, expected);
        }
        assert!(engine.quiet_for().is_some(), "watching is not use");
        drop(client);
        session.await.expect("no panic").expect("ends cleanly");
    }
}
