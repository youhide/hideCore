//! The engine host's life: started when something needs it, stopped on
//! request (ADR 0010: memory comes back by stopping).
//!
//! The engine does not know how a machine is made: a [`Backend`] does
//! (Virtualization.framework on macOS). Everything here is the same on every
//! platform.

use std::io;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use hidecore_core::guest::{AGENT_PORT, AgentMessage, HostMessage};
use hidecore_core::model::{EngineState, Environment, EnvironmentKind, Status};
use tokio::net::UnixStream;
use tokio::sync::{Mutex, watch};

use crate::agent::Agent;

/// Makes machines. Each boot gets a new one.
pub trait Backend: Send + Sync + 'static {
    type Machine: Machine;

    /// Creates and starts a machine; returns once it runs. Blocking.
    fn boot(&self) -> io::Result<Self::Machine>;
}

/// A running machine. Every call blocks.
pub trait Machine: Send + Sync + 'static {
    /// Opens a vsock connection to `port` in the guest.
    fn connect(&self, port: u32) -> io::Result<StdUnixStream>;
    /// Whether it still runs: the guest may have powered itself off.
    fn running(&self) -> bool;
    /// Stops it at once, as pulling the plug.
    fn kill(&self) -> io::Result<()>;
}

/// How long the agent has to answer after the machine starts.
const AGENT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the guest has to power off before it is killed: Docker's own
/// 15 s for its containers to stop, and some room. Shorter than the 30 s
/// launchd waits for the daemon to exit (the agent's `ExitTimeOut`).
const POWER_OFF_TIMEOUT: Duration = Duration::from_secs(20);

pub struct Engine<B: Backend> {
    backend: B,
    machine: Mutex<Option<Arc<B::Machine>>>,
    state: watch::Sender<EngineState>,
    /// Connections in flight, for idle detection.
    active: AtomicUsize,
}

impl<B: Backend> Engine<B> {
    pub fn new(backend: B) -> Arc<Self> {
        Arc::new(Self {
            backend,
            machine: Mutex::new(None),
            state: watch::Sender::new(EngineState::Stopped),
            active: AtomicUsize::new(0),
        })
    }

    pub fn status(&self) -> Status {
        let state = *self.state.borrow();
        Status {
            state,
            environments: vec![Environment {
                name: "docker".into(),
                kind: EnvironmentKind::Docker,
                running: state == EngineState::Running,
            }],
        }
    }

    /// The running machine, started if it is not.
    pub async fn machine(&self) -> io::Result<Arc<B::Machine>> {
        let mut slot = self.machine.lock().await;
        if let Some(machine) = slot.as_ref() {
            let machine = machine.clone();
            if blocking(move || Ok(machine.running())).await? {
                return Ok(slot.as_ref().expect("checked above").clone());
            }
            log!("the VM stopped on its own");
            *slot = None;
        }
        self.state.send_replace(EngineState::Starting);
        let begin = Instant::now();
        let booted = self.boot().await;
        match booted {
            Ok(machine) => {
                log!(
                    "the VM answers, {} ms after start",
                    begin.elapsed().as_millis()
                );
                self.state.send_replace(EngineState::Running);
                *slot = Some(machine.clone());
                Ok(machine)
            }
            Err(error) => {
                self.state.send_replace(EngineState::Stopped);
                Err(error)
            }
        }
    }

    async fn boot(&self) -> io::Result<Arc<B::Machine>> {
        // The backend is borrowed, not moved: boot it on this task's thread
        // through block_in_place, which the multi-threaded runtime allows.
        let machine = Arc::new(tokio::task::block_in_place(|| self.backend.boot())?);
        let deadline = Instant::now() + AGENT_TIMEOUT;
        loop {
            match connect(&machine, AGENT_PORT).await {
                Ok(stream) => match Agent::greet(stream).await {
                    Ok(_) => return Ok(machine),
                    Err(error) => {
                        let _ = blocking({
                            let machine = machine.clone();
                            move || machine.kill()
                        })
                        .await;
                        return Err(error);
                    }
                },
                Err(_) if Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Err(error) => {
                    let _ = blocking({
                        let machine = machine.clone();
                        move || machine.kill()
                    })
                    .await;
                    return Err(io::Error::other(format!(
                        "the guest's agent did not answer: {error}"
                    )));
                }
            }
        }
    }

    /// Follows the engine's state.
    pub fn state(&self) -> watch::Receiver<EngineState> {
        self.state.subscribe()
    }

    /// A connection to `port` in the guest if the machine runs, without
    /// starting it: for what only matters while it runs.
    pub async fn connect_running(&self, port: u32) -> io::Result<Option<UnixStream>> {
        let machine = self.machine.lock().await.clone();
        match machine {
            Some(machine) => connect(&machine, port).await.map(Some),
            None => Ok(None),
        }
    }

    /// A connection to `port` in the guest, starting the machine if needed.
    pub async fn connect(&self, port: u32) -> io::Result<UnixStream> {
        let machine = self.machine().await?;
        connect(&machine, port).await
    }

    /// Counts a connection as activity until the guard is dropped.
    pub fn activity(self: &Arc<Self>) -> Activity<B> {
        self.active.fetch_add(1, Ordering::SeqCst);
        Activity {
            engine: self.clone(),
        }
    }

    /// Powers the guest off, so it can stop its environments cleanly, and
    /// kills the machine if it does not.
    pub async fn stop(&self) -> io::Result<()> {
        let mut slot = self.machine.lock().await;
        let Some(machine) = slot.take() else {
            return Ok(());
        };
        self.state.send_replace(EngineState::Stopping);
        // One deadline for the whole clean stop: a guest stuck in a request
        // (a container waiting on a share) must not hold the Mac up.
        let deadline = Instant::now() + POWER_OFF_TIMEOUT;
        let asked = tokio::time::timeout_at(deadline.into(), async {
            let mut agent = Agent::greet(connect(&machine, AGENT_PORT).await?).await?;
            match agent.ask(&HostMessage::PowerOff).await? {
                AgentMessage::Done => Ok(()),
                other => Err(io::Error::other(format!("unexpected {other:?}"))),
            }
        })
        .await
        .unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "no answer in time")));
        if let Err(error) = &asked {
            log!("the guest did not take the power off ({error}): stopping it");
        }
        while asked.is_ok() && Instant::now() < deadline {
            let machine = machine.clone();
            if !blocking(move || Ok(machine.running())).await? {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let still = {
            let machine = machine.clone();
            blocking(move || Ok(machine.running())).await?
        };
        if still {
            blocking(move || machine.kill()).await?;
        }
        self.state.send_replace(EngineState::Stopped);
        log!("the VM is stopped");
        Ok(())
    }
}

/// See [`Engine::activity`].
pub struct Activity<B: Backend> {
    engine: Arc<Engine<B>>,
}

impl<B: Backend> Drop for Activity<B> {
    fn drop(&mut self) {
        self.engine.active.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn connect<M: Machine>(machine: &Arc<M>, port: u32) -> io::Result<UnixStream> {
    let machine = machine.clone();
    let stream = blocking(move || machine.connect(port)).await?;
    stream.set_nonblocking(true)?;
    UnixStream::from_std(stream)
}

async fn blocking<R: Send + 'static>(
    work: impl FnOnce() -> io::Result<R> + Send + 'static,
) -> io::Result<R> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}

#[cfg(test)]
pub(crate) mod tests {
    //! A machine that is only threads: its agent answers greetings and power
    //! offs, and its streams echo what they receive after their target.

    use std::io::{Read, Write};
    use std::sync::atomic::AtomicBool;

    use hidecore_core::guest::{GUEST_PROTOCOL_VERSION, STREAM_PORT, StreamTarget};
    use hidecore_core::protocol::{FrameDecoder, encode};

    use super::*;

    #[derive(Default)]
    pub struct FakeBackend {
        pub boots: AtomicUsize,
    }

    pub struct FakeMachine {
        running: Arc<AtomicBool>,
    }

    impl Backend for Arc<FakeBackend> {
        type Machine = FakeMachine;

        fn boot(&self) -> io::Result<FakeMachine> {
            self.boots.fetch_add(1, Ordering::SeqCst);
            Ok(FakeMachine {
                running: Arc::new(AtomicBool::new(true)),
            })
        }
    }

    impl Machine for FakeMachine {
        fn connect(&self, port: u32) -> io::Result<StdUnixStream> {
            let (ours, theirs) = StdUnixStream::pair()?;
            let running = self.running.clone();
            std::thread::spawn(move || match port {
                AGENT_PORT => agent(theirs, &running),
                STREAM_PORT => echo(theirs),
                _ => {}
            });
            Ok(ours)
        }

        fn running(&self) -> bool {
            self.running.load(Ordering::SeqCst)
        }

        fn kill(&self) -> io::Result<()> {
            self.running.store(false, Ordering::SeqCst);
            Ok(())
        }
    }

    fn agent(mut stream: StdUnixStream, running: &AtomicBool) {
        let mut decoder = FrameDecoder::new();
        let mut buffer = [0; 4096];
        while let Ok(read) = stream.read(&mut buffer) {
            if read == 0 {
                return;
            }
            decoder.push(&buffer[..read]);
            while let Ok(Some(message)) = decoder.next_message::<HostMessage>() {
                let reply = match message {
                    HostMessage::Hello { .. } => AgentMessage::Hello {
                        version: GUEST_PROTOCOL_VERSION,
                        kernel: "fake".into(),
                        uptime_ms: 1,
                    },
                    HostMessage::PowerOff => {
                        running.store(false, Ordering::SeqCst);
                        AgentMessage::Done
                    }
                    _ => AgentMessage::Pong,
                };
                let _ = stream.write_all(&encode(&reply).expect("encodes"));
            }
        }
    }

    fn echo(mut stream: StdUnixStream) {
        let mut decoder = FrameDecoder::new();
        let mut buffer = [0; 4096];
        loop {
            let Ok(read) = stream.read(&mut buffer) else {
                return;
            };
            if read == 0 {
                return;
            }
            decoder.push(&buffer[..read]);
            if let Ok(Some(StreamTarget::Docker)) = decoder.next_message::<StreamTarget>() {
                break;
            }
        }
        let early = std::mem::take(&mut decoder).into_remaining();
        let _ = stream.write_all(&early);
        let mut reader = stream.try_clone().expect("clones");
        let _ = std::io::copy(&mut reader, &mut stream);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn boots_once_and_stops() {
        let backend = Arc::new(FakeBackend::default());
        let engine = Engine::new(backend.clone());
        assert_eq!(engine.status().state, EngineState::Stopped);
        engine.machine().await.expect("boots");
        engine.machine().await.expect("still running");
        assert_eq!(backend.boots.load(Ordering::SeqCst), 1);
        assert_eq!(engine.status().state, EngineState::Running);
        engine.stop().await.expect("stops");
        assert_eq!(engine.status().state, EngineState::Stopped);
        // The next use boots it again.
        engine.machine().await.expect("boots again");
        assert_eq!(backend.boots.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_machine_that_stopped_is_booted_again() {
        let backend = Arc::new(FakeBackend::default());
        let engine = Engine::new(backend.clone());
        let machine = engine.machine().await.expect("boots");
        machine.kill().expect("stops");
        engine.machine().await.expect("boots again");
        assert_eq!(backend.boots.load(Ordering::SeqCst), 2);
    }
}
