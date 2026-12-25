//! Serial ports for Linux, as USB adapters that hideCore makes up (ADR 0046). So far only the
//! ports with nothing behind them, for trials: no setting turns it on, and nothing lists it.

use std::io;
use std::sync::Arc;

use hidecore_core::guest::{STREAM_PORT, StreamTarget};
use hidecore_core::model::EngineState;
use hidecore_usb::made_up::MadeUp;
use hidecore_usb::{Identity, Port, SPEED, serve};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::engine::{Backend, Engine};
use crate::ports;

/// Names the made-up port that Linux gets each time it starts: `echo`, `endless` or `stuck`.
const TRY: &str = "HIDECORE_TRY_USB";

/// The most that is between the adapter and the tunnel to the guest.
const BETWEEN: usize = 16 << 10;

pub fn try_made_up<B: Backend>(engine: &Arc<Engine<B>>) {
    let Ok(name) = std::env::var(TRY) else {
        return;
    };
    match name.parse() {
        Ok(port) => {
            log!("USB: for a trial, Linux gets the made-up port {port:?} ({TRY})");
            tokio::spawn(keep(engine.clone(), port));
        }
        Err(error) => log!("{TRY}: {error}"),
    }
}

/// Gives it to Linux once in each of its lives.
async fn keep<B: Backend>(engine: Arc<Engine<B>>, port: MadeUp) {
    let mut state = engine.state();
    while state
        .wait_for(|state| *state == EngineState::Running)
        .await
        .is_ok()
    {
        match give(&engine, &port.identity(), port).await {
            Ok(()) => log!("USB: the made-up port is gone from Linux"),
            Err(error) => log!("USB: {error}"),
        }
        if state.wait_for(|state| !state.is_up()).await.is_err() {
            return;
        }
    }
}

/// Is a serial adapter for Linux, until either side ends it. The VM is not started for it, nor
/// kept awake by it.
async fn give<B: Backend, P: Port>(
    engine: &Arc<Engine<B>>,
    who: &Identity,
    port: P,
) -> io::Result<()> {
    match engine.connect_running(STREAM_PORT).await? {
        Some(guest) => across(guest, who, port).await,
        None => Ok(()),
    }
}

/// The same over a connection to the guest's agent.
async fn across(
    guest: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    who: &Identity,
    port: impl Port,
) -> io::Result<()> {
    let target = StreamTarget::UsbSerial {
        speed: SPEED,
        name: who.link(),
    };
    let tunnel = ports::ask_for(guest, target)
        .await?
        .map_err(io::Error::other)?;
    let (ours, theirs) = tokio::io::duplex(BETWEEN);
    // Whichever ends first ends the other, by what it leaves closed.
    let (carried, served) = tokio::join!(hidecore_stream::relay(theirs, tunnel), async {
        serve(ours, who, port).await
    });
    served.and(ports::finished(carried))
}

#[cfg(test)]
mod tests {
    use hidecore_core::guest::AgentMessage;
    use hidecore_core::protocol::{FrameDecoder, encode};
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

    use super::*;

    /// The agent's end, once it was asked for an adapter.
    async fn asked(mut agent: DuplexStream, answer: AgentMessage) -> DuplexStream {
        let mut decoder = FrameDecoder::new();
        let target = loop {
            if let Some(target) = decoder.next_message::<StreamTarget>().unwrap() {
                break target;
            }
            let mut buffer = [0; 512];
            let read = agent.read(&mut buffer).await.unwrap();
            decoder.push(&buffer[..read]);
        };
        let name = "usb-hideCore_Made-up_serial_port_echo-if00".to_owned();
        assert_eq!(target, StreamTarget::UsbSerial { speed: 2, name });
        let early = decoder.into_remaining();
        assert!(early.is_empty(), "nothing before the answer: {early:?}");
        agent.write_all(&encode(&answer).unwrap()).await.unwrap();
        agent
    }

    #[tokio::test]
    async fn a_linux_without_usb_says_so() {
        let (ours, agent) = duplex(4096);
        let message = "no USB".to_owned();
        let who = MadeUp::Echo.identity();
        let (given, _) = tokio::join!(
            across(ours, &who, MadeUp::Echo),
            asked(agent, AgentMessage::Error { message })
        );
        assert_eq!(given.unwrap_err().to_string(), "no USB");
    }

    #[tokio::test]
    async fn linux_talks_to_the_adapter_until_it_lets_go() {
        let (ours, agent) = duplex(4096);
        let given =
            tokio::spawn(async move { across(ours, &MadeUp::Echo.identity(), MadeUp::Echo).await });
        let agent = asked(agent, AgentMessage::Done).await;
        let (mut linux, kernel) = duplex(4096);
        let relay = tokio::spawn(hidecore_stream::relay(kernel, agent));
        // It wants to know what the device is.
        let words = [1, 7, 0x1_0002, 1, 0, 0, 18, 0, 0, 0];
        let mut question: Vec<u8> = words
            .iter()
            .flat_map(|word: &u32| word.to_be_bytes())
            .collect();
        question.extend([0x80, 6, 0, 1, 0, 0, 18, 0]);
        linux.write_all(&question).await.unwrap();
        let mut answer = [0; 48 + 18];
        linux.read_exact(&mut answer).await.unwrap();
        assert_eq!(answer[..8], [0, 0, 0, 3, 0, 0, 0, 7]);
        assert_eq!(answer[48..50], [18, 1]);
        drop(linux);
        given.await.unwrap().unwrap();
        relay.await.unwrap().unwrap();
    }
}

/// Against the real agent and the real kernel, which `guest/usb-test.sh` boots.
#[cfg(all(test, unix))]
mod guest_tests {
    use std::time::{Duration, Instant};

    use hidecore_core::guest::{AGENT_PORT, AgentMessage, HostMessage};
    use hidecore_platform::ipc::Stream;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::task::JoinHandle;

    use super::*;
    use crate::agent::Agent;

    /// Through the socket of vhost-device-vsock, which wants to hear the port first.
    async fn connect(port: u32) -> Stream {
        let socket = std::env::var("HIDECORE_TEST_VSOCK").expect("guest/usb-test.sh says it");
        let mut stream = Stream::connect(socket).await.unwrap();
        let line = format!("CONNECT {port}\n");
        stream.write_all(line.as_bytes()).await.unwrap();
        while stream.read_u8().await.expect("the agent listens") != b'\n' {}
        let (ours, theirs) = Stream::pair().unwrap();
        tokio::spawn(pass_on(theirs, stream));
        ours
    }

    /// vhost-device-vsock 0.4 does not tell the guest of a connection that was closed with bytes
    /// unread. So nothing stays unread here when `one` is closed.
    async fn pass_on(one: Stream, vsock: Stream) {
        let (mut one_reader, mut one_writer) = one.into_split();
        let (mut vsock_reader, mut vsock_writer) = vsock.into_split();
        tokio::join!(
            async {
                let _ = tokio::io::copy(&mut one_reader, &mut vsock_writer).await;
                let _ = vsock_writer.shutdown().await;
            },
            async {
                let _ = tokio::io::copy(&mut vsock_reader, &mut one_writer).await;
                let _ = one_writer.shutdown().await;
                let _ = tokio::io::copy(&mut vsock_reader, &mut tokio::io::sink()).await;
            }
        );
    }

    /// What a command in the guest says.
    async fn sh(command: &str) -> String {
        let mut agent = Agent::greet(connect(AGENT_PORT).await).await.unwrap();
        let argv = ["sh", "-c", command].map(str::to_owned).to_vec();
        match agent.ask(&HostMessage::Run { argv }).await.unwrap() {
            AgentMessage::Output { stdout, stderr, .. } => format!("{stdout}{stderr}"),
            other => panic!("{other:?}"),
        }
    }

    async fn until(command: &str, says: &str) {
        let begin = Instant::now();
        loop {
            let said = sh(command).await;
            if said.trim() == says {
                return;
            }
            assert!(
                begin.elapsed() < Duration::from_secs(30),
                "{command}: {said}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn given(port: MadeUp) -> JoinHandle<io::Result<()>> {
        let guest = connect(STREAM_PORT).await;
        tokio::spawn(async move { across(guest, &port.identity(), port).await })
    }

    /// As when the daemon goes: nobody says goodbye.
    async fn cut(given: JoinHandle<io::Result<()>>) {
        given.abort();
        assert!(given.await.unwrap_err().is_cancelled());
    }

    const NAMES: &str = "ls /dev/serial/by-id | tr '\\n' ' '";
    const PORTS: &str = "ls /dev | grep -c ttyACM";
    const ECHO: &str = "usb-hideCore_Made-up_serial_port_echo-if00";
    const STUCK: &str = "usb-hideCore_Made-up_serial_port_stuck-if00";

    async fn says_hello() {
        let hello = format!(
            "stty -F /dev/serial/by-id/{ECHO} raw -echo 921600 && \
             exec 3<>/dev/serial/by-id/{ECHO} && echo hello >&3 && head -n1 <&3"
        );
        assert_eq!(sh(&hello).await, "hello\n");
    }

    #[tokio::test]
    #[ignore = "guest/usb-test.sh runs it"]
    async fn the_guest_has_a_port_for_as_long_as_the_daemon_gives_it() {
        until(PORTS, "0").await;
        let echo = given(MadeUp::Echo).await;
        until(NAMES, ECHO).await;
        says_hello().await;

        // The daemon goes: Linux has neither the port nor its name. Then it is given again.
        cut(echo).await;
        until(PORTS, "0").await;
        until(NAMES, "").await;
        let echo = given(MadeUp::Echo).await;
        until(NAMES, ECHO).await;
        says_hello().await;

        // A second one beside it, which goes while a program writes to it.
        let stuck = given(MadeUp::Stuck).await;
        until(NAMES, &format!("{ECHO} {STUCK}")).await;
        sh(&format!(
            "cat /dev/zero > /dev/serial/by-id/{STUCK} 2>/dev/null & echo $! > /run/usb-test"
        ))
        .await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        let writes = "kill -0 $(cat /run/usb-test) 2>/dev/null && echo yes || echo no";
        assert_eq!(sh(writes).await, "yes\n");
        cut(stuck).await;
        until(NAMES, ECHO).await;
        until(writes, "no").await;
        says_hello().await;

        // Linux lets go of it, and the daemon hears that.
        sh("echo 0 > /sys/devices/platform/vhci_hcd.0/detach").await;
        let ended = tokio::time::timeout(Duration::from_secs(10), echo).await;
        ended.expect("it ends").unwrap().unwrap();
        until(NAMES, "").await;

        // Given and cut off at once, before Linux knows what it is, and more often than there are
        // places for devices.
        for wait in 0..20 {
            let echo = given(MadeUp::Echo).await;
            tokio::time::sleep(Duration::from_millis(wait * 40)).await;
            cut(echo).await;
        }
        until(PORTS, "0").await;
        until(NAMES, "").await;
        let echo = given(MadeUp::Echo).await;
        until(NAMES, ECHO).await;
        says_hello().await;
        cut(echo).await;
    }
}
