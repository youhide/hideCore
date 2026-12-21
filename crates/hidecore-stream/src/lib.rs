//! Carries one connection through a tunnel between the host and the guest,
//! with flow control of its own (ADR 0019).
//!
//! All vsock connections of a VM share one queue, and
//! Virtualization.framework stops reading it while any of them has bytes its
//! host end does not take: one client that stops reading would freeze every
//! other. So each end always empties the tunnel at once, and neither sends
//! more than [`WINDOW`] bytes the other has not passed on.
//!
//! Both ends run [`relay`]. In the tunnel, each way, come frames: a kind, a
//! big-endian `u32`, and for [`DATA`] that many bytes.

use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, WriteHalf};
use tokio::sync::{Mutex, Notify, Semaphore, mpsc};

/// Bytes of the connection: the number says how many follow.
pub const DATA: u8 = 0;
/// The number says how many bytes were passed on: that many more may come.
pub const CREDIT: u8 = 1;
/// No more [`DATA`] this way. The number is 0.
pub const END: u8 = 2;

/// The most bytes on their way to an end that has not passed them on.
pub const WINDOW: usize = 1 << 20;

/// The most bytes in one frame.
const CHUNK: usize = 64 << 10;

/// Credit is given back in pieces of this size, not for every write.
const CREDIT_STEP: usize = WINDOW / 4;

const HEADER: usize = 5;

/// What goes before a frame's bytes.
pub fn header(kind: u8, number: u32) -> [u8; HEADER] {
    let [a, b, c, d] = number.to_be_bytes();
    [kind, a, b, c, d]
}

/// What the receiver hands to the writer of the plain side.
enum Arrived {
    Bytes(Vec<u8>),
    End,
    /// The tunnel broke before its end.
    Cut(io::Error),
}

/// Carries bytes between `plain`, the connection itself, and `tunnel`, whose
/// other end runs this too, until both ways ended or one side is gone.
/// Closing one way of `plain` closes that way on the other end only.
pub async fn relay<P, T>(plain: P, tunnel: T) -> io::Result<()>
where
    P: AsyncRead + AsyncWrite + Unpin,
    T: AsyncRead + AsyncWrite + Unpin,
{
    let (mut plain_reader, mut plain_writer) = tokio::io::split(plain);
    let (tunnel_reader, tunnel_writer) = tokio::io::split(tunnel);
    let tunnel_writer = Mutex::new(tunnel_writer);
    let credit = Semaphore::new(WINDOW);
    let waiting = AtomicUsize::new(0);
    let gone = Notify::new();
    // Never holds more than `WINDOW` bytes: `receive` sees to it.
    let (arrived, mut arrivals) = mpsc::unbounded_channel();

    let send = async {
        tokio::select! {
            result = send(&mut plain_reader, &tunnel_writer, &credit) => result,
            // What already arrived is still passed on.
            () = gone.notified() => Ok(()),
        }
    };
    let pass_on = async {
        let mut owed = 0;
        while let Some(next) = arrivals.recv().await {
            let bytes = match next {
                Arrived::Bytes(bytes) => bytes,
                Arrived::End => break,
                Arrived::Cut(error) => return Err(error),
            };
            plain_writer.write_all(&bytes).await?;
            waiting.fetch_sub(bytes.len(), Ordering::Relaxed);
            owed += bytes.len();
            if owed >= CREDIT_STEP {
                // If the tunnel is gone, `receive` is the one to say so.
                let _ = write_frame(&tunnel_writer, &header(CREDIT, owed as u32)).await;
                owed = 0;
            }
        }
        plain_writer.shutdown().await
    };
    let receive = async {
        receive(tunnel_reader, &arrived, &credit, &waiting).await;
        gone.notify_one();
        std::future::pending::<()>().await;
    };
    tokio::select! {
        result = async { tokio::try_join!(send, pass_on) } => result.map(drop),
        () = receive => unreachable!("waits forever once the tunnel ended"),
    }
}

/// Reads the plain side into the tunnel, as far as the other end has room.
/// Fails only when the plain side does: a broken tunnel is `receive`'s.
async fn send<P: AsyncRead + Unpin, T: AsyncWrite>(
    plain: &mut P,
    tunnel: &Mutex<WriteHalf<T>>,
    credit: &Semaphore,
) -> io::Result<()> {
    let mut frame = vec![0; HEADER + CHUNK];
    loop {
        // Waits for one byte's room, then takes what there is.
        credit.acquire().await.expect("never closed").forget();
        let more = credit.available_permits().min(CHUNK - 1);
        let more = credit.try_acquire_many(more as u32).map_or(0, |permits| {
            permits.forget();
            more
        });
        let room = 1 + more;
        let read = plain.read(&mut frame[HEADER..HEADER + room]).await?;
        credit.add_permits(room - read);
        let kind = if read == 0 { END } else { DATA };
        frame[..HEADER].copy_from_slice(&header(kind, read as u32));
        if write_frame(tunnel, &frame[..HEADER + read]).await.is_err() || read == 0 {
            return Ok(());
        }
    }
}

async fn write_frame<T: AsyncWrite>(tunnel: &Mutex<WriteHalf<T>>, frame: &[u8]) -> io::Result<()> {
    let mut tunnel = tunnel.lock().await;
    tunnel.write_all(frame).await?;
    tunnel.flush().await
}

/// Empties the tunnel as fast as it fills, until it closes. Never waits for
/// anything else: that is the point of all this.
async fn receive<T: AsyncRead + Unpin>(
    tunnel: T,
    arrived: &mpsc::UnboundedSender<Arrived>,
    credit: &Semaphore,
    waiting: &AtomicUsize,
) {
    let mut tunnel = BufReader::with_capacity(CHUNK, tunnel);
    let mut ended = false;
    let error = loop {
        match read_frame(&mut tunnel, credit, waiting).await {
            // Credit may still come for the other way.
            Ok(Some(Arrived::End)) => {
                ended = true;
                let _ = arrived.send(Arrived::End);
            }
            Ok(Some(next)) => {
                let _ = arrived.send(next);
            }
            Ok(None) => {}
            Err(error) => break error,
        }
    };
    if !ended {
        let _ = arrived.send(Arrived::Cut(error));
    }
}

async fn read_frame<T: AsyncRead + Unpin>(
    tunnel: &mut T,
    credit: &Semaphore,
    waiting: &AtomicUsize,
) -> io::Result<Option<Arrived>> {
    let broken = |what| Err(io::Error::new(io::ErrorKind::InvalidData, what));
    let kind = tunnel.read_u8().await?;
    let number = tunnel.read_u32().await? as usize;
    match kind {
        DATA => {
            if number > CHUNK || waiting.fetch_add(number, Ordering::Relaxed) + number > WINDOW {
                return broken("the other end sent more than there is room for");
            }
            let mut bytes = vec![0; number];
            tunnel.read_exact(&mut bytes).await?;
            Ok(Some(Arrived::Bytes(bytes)))
        }
        CREDIT if number <= WINDOW && credit.available_permits() + number <= WINDOW => {
            credit.add_permits(number);
            Ok(None)
        }
        END => Ok(Some(Arrived::End)),
        _ => broken("not a frame"),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{DuplexStream, duplex};
    use tokio::time::timeout;

    use super::*;

    /// A client and a server with two relays and a small tunnel between.
    fn connected() -> (DuplexStream, DuplexStream) {
        let (client, near) = duplex(1000);
        let (server, far) = duplex(1000);
        let (one, other) = duplex(777);
        tokio::spawn(relay(near, one));
        tokio::spawn(relay(far, other));
        (client, server)
    }

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 % 251) as u8).collect()
    }

    #[tokio::test]
    async fn carries_more_than_a_window_both_ways() {
        let (client, server) = connected();
        let sent = pattern(3 * WINDOW + 17);
        let (mut client_reader, mut client_writer) = tokio::io::split(client);
        let (mut server_reader, mut server_writer) = tokio::io::split(server);
        let (mut there, mut back) = (Vec::new(), Vec::new());
        let result = tokio::try_join!(
            async {
                client_writer.write_all(&sent).await?;
                client_writer.shutdown().await
            },
            async {
                server_writer.write_all(&sent).await?;
                server_writer.shutdown().await
            },
            server_reader.read_to_end(&mut there),
            client_reader.read_to_end(&mut back),
        );
        result.expect("carries");
        assert!(there == sent && back == sent);
    }

    #[tokio::test]
    async fn one_way_can_end_first() {
        let (mut client, mut server) = connected();
        client.write_all(b"question").await.expect("writes");
        client.shutdown().await.expect("ends its way");
        let mut question = Vec::new();
        server.read_to_end(&mut question).await.expect("reads");
        assert_eq!(question, b"question");
        server.write_all(b"answer").await.expect("writes");
        drop(server);
        let mut answer = Vec::new();
        client.read_to_end(&mut answer).await.expect("reads");
        assert_eq!(answer, b"answer");
    }

    /// The reason for all this: what nobody reads never stays in the tunnel.
    #[tokio::test]
    async fn an_unread_connection_leaves_the_tunnel_empty() {
        let (mut server, far) = duplex(1000);
        let (one, mut tunnel) = duplex(4 * WINDOW);
        tokio::spawn(relay(far, one));
        let flood = tokio::spawn(async move {
            let bytes = pattern(WINDOW);
            loop {
                if server.write_all(&bytes).await.is_err() {
                    return;
                }
            }
        });
        // No credit goes back: exactly a window comes, and then nothing.
        let mut data = 0;
        while let Ok(header) = timeout(Duration::from_millis(300), async {
            let kind = tunnel.read_u8().await.expect("a kind");
            (kind, tunnel.read_u32().await.expect("a number") as usize)
        })
        .await
        {
            assert_eq!(header.0, DATA);
            let mut bytes = vec![0; header.1];
            tunnel.read_exact(&mut bytes).await.expect("its bytes");
            data += header.1;
        }
        assert_eq!(data, WINDOW);
        drop(tunnel);
        timeout(Duration::from_secs(5), flood)
            .await
            .expect("the connection closes with its tunnel")
            .expect("no panic");
    }

    #[tokio::test]
    async fn a_broken_tunnel_delivers_what_came_and_fails() {
        let (mut client, near) = duplex(1000);
        let (one, mut tunnel) = duplex(1000);
        let relay = tokio::spawn(relay(near, one));
        tunnel.write_all(&header(DATA, 3)).await.expect("writes");
        tunnel.write_all(b"abc").await.expect("writes");
        drop(tunnel);
        let mut got = Vec::new();
        client.read_to_end(&mut got).await.expect("reads");
        assert_eq!(got, b"abc");
        let error = relay.await.expect("no panic").expect_err("cut short");
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[tokio::test]
    async fn refuses_more_than_its_window() {
        let (_client, near) = duplex(10);
        let (one, mut tunnel) = duplex(4 * WINDOW);
        let relay = tokio::spawn(relay(near, one));
        let mut frame = header(DATA, CHUNK as u32).to_vec();
        frame.resize(HEADER + CHUNK, 7);
        for _ in 0..=WINDOW / CHUNK {
            tunnel.write_all(&frame).await.expect("writes");
        }
        // Its error waits behind bytes nobody reads, so close the client.
        drop(_client);
        assert!(relay.await.expect("no panic").is_err());
    }
}
