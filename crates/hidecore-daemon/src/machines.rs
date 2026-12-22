//! Linux machines, on the host's side (ADR 0023): what clients ask for goes to
//! the agent, and what the agent last said is remembered for while the VM is
//! stopped.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use hidecore_core::guest::{AGENT_PORT, AgentMessage, HostMessage, STREAM_PORT, StreamTarget};
use hidecore_core::machine::{Machine, NewMachine, Progress, Session, Share};
use hidecore_core::model::EngineState;
use hidecore_core::protocol::{FrameDecoder, ServerMessage, encode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

use crate::agent::Agent;
use crate::control::send;
use crate::engine::{Backend, Engine};

/// Reads the machines there were from `file`, and writes them there whenever
/// they change. For as long as the daemon runs.
pub async fn remember<B: Backend>(engine: Arc<Engine<B>>, file: PathBuf) {
    match std::fs::read(&file) {
        Ok(text) => match serde_json::from_slice::<Vec<Machine>>(&text) {
            Ok(mut machines) => {
                for machine in &mut machines {
                    machine.running = false;
                }
                engine.note_machines(machines);
            }
            Err(error) => log!("{}: {error}", file.display()),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => log!("{}: {error}", file.display()),
    }
    let mut machines = engine.machines();
    machines.borrow_and_update();
    while machines.changed().await.is_ok() {
        let now = machines.borrow_and_update().clone();
        let written = serde_json::to_vec(&now)
            .map_err(io::Error::other)
            .and_then(|text| {
                let new = file.with_extension("json.new");
                std::fs::write(&new, text)?;
                std::fs::rename(&new, &file)
            });
        if let Err(error) = written {
            log!("{}: {error}", file.display());
        }
    }
}

/// Asks the agent for something that is done or not. Starts the VM.
pub async fn ask<B: Backend>(engine: &Arc<Engine<B>>, message: HostMessage) -> io::Result<()> {
    let _activity = engine.activity();
    let mut agent = Agent::greet(engine.connect(AGENT_PORT).await?).await?;
    agent.send(&message).await?;
    match agent.next().await? {
        AgentMessage::Done => Ok(()),
        // In the agent's words, which are for the user.
        AgentMessage::Error { message } => Err(io::Error::other(message)),
        other => Err(io::Error::other(format!("unexpected {other:?}"))),
    }
}

/// Makes a machine and tells the client how it goes. A client that leaves
/// gives it up.
pub async fn make<B: Backend>(
    mut client: UnixStream,
    engine: &Arc<Engine<B>>,
    machine: NewMachine,
) -> io::Result<()> {
    let _activity = engine.activity();
    let mut guest = match open(engine, StreamTarget::NewMachine { machine }).await {
        Ok(guest) => guest,
        Err(error) => {
            let message = error.to_string();
            return send(&mut client, &ServerMessage::Error { message }).await;
        }
    };
    let mut decoder = FrameDecoder::new();
    let mut buffer = [0; 4096];
    let mut more = [0];
    loop {
        while let Some(progress) = decoder.next_message().map_err(io::Error::other)? {
            let last = matches!(progress, Progress::Done | Progress::Failed { .. });
            send(&mut client, &ServerMessage::Progress { progress }).await?;
            if last {
                return Ok(());
            }
        }
        tokio::select! {
            read = guest.read(&mut buffer) => match read? {
                0 => {
                    let progress = Progress::Failed {
                        message: "the VM stopped".to_owned(),
                    };
                    return send(&mut client, &ServerMessage::Progress { progress }).await;
                }
                read => decoder.push(&buffer[..read]),
            },
            read = client.read(&mut more) => {
                if !matches!(read, Ok(1..)) {
                    return Ok(());
                }
            }
        }
    }
}

/// Runs a program in a machine, started first if it does not run, and carries
/// it to its end.
pub async fn session<B: Backend>(
    mut client: UnixStream,
    engine: &Arc<Engine<B>>,
    session: Session,
    shares: &[Share],
) -> io::Result<()> {
    let _activity = engine.activity();
    let mut state = engine.state();
    let begun = async {
        let start = HostMessage::StartMachine {
            name: session.machine.clone(),
            shares: shares.to_vec(),
        };
        ask(engine, start).await?;
        let mut guest = open(engine, StreamTarget::Session { session }).await?;
        // The answer, and no byte more: what comes after it is the session.
        let mut head = [0; 4];
        guest.read_exact(&mut head).await?;
        let mut frame = vec![0; u32::from_be_bytes(head) as usize];
        guest.read_exact(&mut frame).await?;
        match serde_json::from_slice(&frame).map_err(io::Error::other)? {
            AgentMessage::Done => Ok(guest),
            AgentMessage::Error { message } => Err(io::Error::other(message)),
            other => Err(io::Error::other(format!("unexpected {other:?}"))),
        }
    };
    let guest = match begun.await {
        Ok(guest) => guest,
        Err(error) => {
            let message = error.to_string();
            return send(&mut client, &ServerMessage::Error { message }).await;
        }
    };
    send(&mut client, &ServerMessage::Done).await?;
    tokio::select! {
        result = hidecore_stream::relay(client, guest) => match result {
            // Either end may be gone first.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::BrokenPipe
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::UnexpectedEof
                ) =>
            {
                Ok(())
            }
            result => result,
        },
        _ = state.wait_for(|state| *state == EngineState::Stopped) => Ok(()),
    }
}

async fn open<B: Backend>(engine: &Arc<Engine<B>>, target: StreamTarget) -> io::Result<UnixStream> {
    let mut guest = engine.connect(STREAM_PORT).await?;
    guest
        .write_all(&encode(&target).map_err(io::Error::other)?)
        .await?;
    Ok(guest)
}
