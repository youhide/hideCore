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
            };
            client
                .write_all(&encode(&reply).map_err(io::Error::other)?)
                .await?;
        }
    }
}

fn result(outcome: io::Result<()>) -> ServerMessage {
    match outcome {
        Ok(()) => ServerMessage::Done,
        Err(error) => ServerMessage::Error {
            message: error.to_string(),
        },
    }
}
