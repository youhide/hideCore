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
use tokio::sync::{Mutex, Semaphore, mpsc, oneshot};
use tokio::task::JoinHandle;

/// Bytes of the connection: the number says how many follow.
pub const DATA: u8 = 0;
/// The number says how many bytes were passed on: that many more may come.
pub const CREDIT: u8 = 1;
/// No more [`DATA`] this way. The number is 0.
pub const END: u8 = 2;
/// The connection at this end broke, and not the tunnel. Nothing comes after it. The number
/// is 0.
pub const BROKEN: u8 = 3;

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
    /// The tunnel, or the connection beyond it, broke before its end.
    Cut(io::Error),
}

/// Carries bytes between `plain`, the connection itself, and `tunnel`, whose
/// other end runs this too, until both ways ended or one side is gone.
/// Closing one way of `plain` closes that way on the other end only.
///
/// `plain` is let go as soon as both its ways ended, and this returns. The tunnel then
/// stays, without anybody who waits for it, until the other end is done too: it may still
/// pass on what came, and give credit for it. A tunnel that is gone by then can take the
/// last bytes with it, and nobody would know.
///
/// Who takes no more may still have something to say, as a program that ended without reading
/// all of its input: that still arrives. What comes for it meanwhile goes nowhere, and no more
/// is taken once it has said all.
///
/// An error of the kind [`io::ErrorKind::UnexpectedEof`] is the tunnel's: it broke before
/// all had come. One of the kind [`io::ErrorKind::ConnectionReset`] may be that of the
/// connection beyond it. The other end hears of an error, and of this being dropped, at once.
pub async fn relay<P, T>(plain: P, tunnel: T) -> io::Result<()>
where
    P: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (done, is_done) = oneshot::channel();
    let mut carrying = Carrying(Some(tokio::spawn(carry(plain, tunnel, done))));
    let result = is_done.await;
    // What is left of it is between the two ends.
    carrying.0 = None;
    result.unwrap_or_else(|_| Err(io::Error::other("the relay ended in the middle")))
}

/// Ends the task with whoever waited for it.
struct Carrying(Option<JoinHandle<()>>);

impl Drop for Carrying {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            task.abort();
        }
    }
}

async fn carry<P, T>(plain: P, tunnel: T, done: oneshot::Sender<io::Result<()>>)
where
    P: AsyncRead + AsyncWrite + Unpin,
    T: AsyncRead + AsyncWrite + Unpin,
{
    let (mut plain_reader, mut plain_writer) = tokio::io::split(plain);
    let (tunnel_reader, tunnel_writer) = tokio::io::split(tunnel);
    let tunnel_writer = &Mutex::new(Frames {
        tunnel: tunnel_writer,
        within: false,
    });
    let credit = &Semaphore::new(WINDOW);
    let waiting = &AtomicUsize::new(0);
    // Closed once nothing more comes through the tunnel.
    let gone = &Semaphore::new(0);
    // Never holds more than `WINDOW` bytes: `receive` sees to it.
    let (arrived, mut arrivals) = mpsc::unbounded_channel();

    // Closed once all that the connection says was sent.
    let sent = &Semaphore::new(0);

    // Each has its half of the connection, and lets go of it when it is done.
    let send = async move {
        let result = tokio::select! {
            result = send(&mut plain_reader, tunnel_writer, credit) => result,
            // What already arrived is still passed on.
            _ = gone.acquire() => Ok(()),
        };
        sent.close();
        result
    };
    let pass_on = async move {
        let mut owed = 0;
        let mut refused = false;
        loop {
            let next = tokio::select! {
                next = arrivals.recv() => next,
                _ = sent.acquire(), if refused => None,
            };
            let bytes = match next {
                Some(Arrived::Bytes(bytes)) => bytes,
                Some(Arrived::End) | None => break,
                Some(Arrived::Cut(error)) => return Err(error),
            };
            if !refused {
                refused = pass(&mut plain_writer, &bytes).await.is_err();
            }
            waiting.fetch_sub(bytes.len(), Ordering::Relaxed);
            owed += bytes.len();
            if owed >= CREDIT_STEP {
                // If the tunnel is gone, `receive` is the one to say so.
                let credit = header(CREDIT, owed as u32);
                still_whole(tunnel_writer.lock().await.frame(&credit).await)?;
                owed = 0;
            }
        }
        if refused {
            // If its other way fails too, `send` says so.
            let _ = sent.acquire().await;
            return Ok(());
        }
        plain_writer.shutdown().await
    };
    let receive = async {
        receive(tunnel_reader, &arrived, credit, waiting).await;
        gone.close();
        std::future::pending::<()>().await;
    };
    let carry = async {
        let result = tokio::try_join!(send, pass_on).map(drop);
        let failed = result.is_err();
        // Who waited may be gone: then this task is over anyway.
        let _ = done.send(result);
        let mut tunnel_writer = tunnel_writer.lock().await;
        if failed {
            // In the middle of a frame there is no way to say it but to be gone.
            if tunnel_writer.within || gone.is_closed() {
                return;
            }
            let _ = tunnel_writer.frame(&header(BROKEN, 0)).await;
        }
        if tunnel_writer.tunnel.shutdown().await.is_ok() {
            drop(tunnel_writer);
            // Until the other end has said the same, or is gone.
            let _ = gone.acquire().await;
        }
    };
    tokio::select! {
        () = carry => {}
        () = receive => unreachable!("waits forever once the tunnel ended"),
    }
}

/// What becomes of a frame that could not be written. If the tunnel is gone, `receive` says so,
/// after what came through it. But macOS also refuses bytes when it has no room for them in any
/// socket ("No buffer space available"), and may have taken some without telling how many. That
/// tunnel still stands, and nothing can follow in it: neither end may wait for more.
fn still_whole(written: io::Result<()>) -> io::Result<bool> {
    match written {
        Ok(()) => Ok(true),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::BrokenPipe
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::NotConnected
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(cut(error)),
    }
}

/// What broke the tunnel, told from what a client does that leaves.
fn cut(error: io::Error) -> io::Error {
    match error.kind() {
        io::ErrorKind::InvalidData => error,
        _ => io::Error::new(
            io::ErrorKind::UnexpectedEof,
            format!("cut off before its end: {error}"),
        ),
    }
}

/// Carries what a tunnel holds between two connections, each way for itself: what still comes
/// one way arrives although the other failed. `tokio`'s own copying ends both at once, with
/// what it still had.
pub async fn join<A, B>(one: A, other: B)
where
    A: AsyncRead + AsyncWrite + Unpin,
    B: AsyncRead + AsyncWrite + Unpin,
{
    let (one_reader, one_writer) = tokio::io::split(one);
    let (other_reader, other_writer) = tokio::io::split(other);
    let (there, back) = (Semaphore::new(0), Semaphore::new(0));
    tokio::join!(
        way(one_reader, other_writer, &there, &back),
        way(other_reader, one_writer, &back, &there),
    );
}

/// Writes it all, and leaves none of it with a writer that keeps some to itself, as TLS does.
async fn pass<W: AsyncWrite + Unpin>(writer: &mut W, bytes: &[u8]) -> io::Result<()> {
    writer.write_all(bytes).await?;
    writer.flush().await
}

/// One way, whose end `mine` tells.
async fn way<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    mut reader: R,
    mut writer: W,
    mine: &Semaphore,
    others: &Semaphore,
) {
    let mut buffer = vec![0; CHUNK];
    let taken = loop {
        match reader.read(&mut buffer).await {
            // Either way it was all that came.
            Ok(0) | Err(_) => {
                let _ = writer.shutdown().await;
                break true;
            }
            Ok(read) if pass(&mut writer, &buffer[..read]).await.is_err() => break false,
            Ok(_) => {}
        }
    };
    mine.close();
    if !taken {
        // Nobody takes this any more. But a connection that is closed with bytes unread may
        // lose those that go the other way.
        let mut nowhere = tokio::io::sink();
        tokio::select! {
            _ = tokio::io::copy(&mut reader, &mut nowhere) => {}
            _ = others.acquire() => {}
        }
    }
}

/// Reads the plain side into the tunnel, as far as the other end has room.
/// Fails when the plain side does, or half a frame is in a tunnel that still stands: one that
/// is gone is `receive`'s.
async fn send<P: AsyncRead + Unpin, T: AsyncWrite>(
    plain: &mut P,
    tunnel: &Mutex<Frames<T>>,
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
        let mut tunnel = tunnel.lock().await;
        if !still_whole(tunnel.frame(&frame[..HEADER + read]).await)? || read == 0 {
            return Ok(());
        }
    }
}

/// The tunnel, to be written to.
struct Frames<T> {
    tunnel: WriteHalf<T>,
    /// A frame was begun, and not all of it was written.
    within: bool,
}

impl<T: AsyncWrite> Frames<T> {
    /// Nothing follows a frame that was not written whole: the other end would take it for
    /// what is missing, and pass it on.
    async fn frame(&mut self, frame: &[u8]) -> io::Result<()> {
        if self.within {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.within = true;
        self.tunnel.write_all(frame).await?;
        self.within = false;
        self.tunnel.flush().await
    }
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
            Ok(Some(Arrived::Cut(error))) => {
                let _ = arrived.send(Arrived::Cut(error));
                return;
            }
            Ok(Some(next)) => {
                let _ = arrived.send(next);
            }
            Ok(None) => {}
            Err(error) => break error,
        }
    };
    if !ended {
        let _ = arrived.send(Arrived::Cut(cut(error)));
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
        BROKEN => Ok(Some(Arrived::Cut(io::Error::new(
            io::ErrorKind::ConnectionReset,
            "the connection at the other end broke",
        )))),
        _ => broken("not a frame"),
    }
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::task::{Context, Poll, ready};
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

    /// Credit for the last bytes comes after them. If nobody takes it, what carries the
    /// tunnel may drop those bytes with it.
    #[tokio::test]
    async fn the_tunnel_stays_until_the_other_end_has_passed_all_on() {
        let (mut server, far) = duplex(1000);
        let (one, mut tunnel) = duplex(4 * WINDOW);
        let relay = tokio::spawn(relay(far, one));
        tunnel.write_all(&header(END, 0)).await.expect("ends");
        server.write_all(b"the last").await.expect("writes");
        server.shutdown().await.expect("ends");
        let mut came = [0; HEADER + 8 + HEADER];
        tunnel.read_exact(&mut came).await.expect("all of it");
        assert_eq!(came[HEADER + 8], END);

        // Whoever waits for the connection goes on, and the connection is let go.
        let ended = timeout(Duration::from_secs(5), relay).await;
        ended.expect("in time").expect("no panic").expect("whole");
        let left = timeout(Duration::from_secs(5), server.write_all(&[0; 2000])).await;
        assert!(left.expect("in time").is_err());

        // It has said that this was all, and still takes what comes.
        let end = timeout(Duration::from_secs(5), tunnel.read(&mut came)).await;
        assert_eq!(end.expect("an end").expect("no error"), 0);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let credit = header(CREDIT, 8);
        tunnel.write_all(&credit).await.expect("taken");
        // Not for ever.
        tunnel.shutdown().await.expect("ends");
        let gone = async {
            while tunnel.write_all(&credit).await.is_ok() {
                tokio::task::yield_now().await;
            }
        };
        let gone = timeout(Duration::from_secs(5), gone).await;
        gone.expect("lets go of the tunnel");
    }

    #[tokio::test]
    async fn who_leaves_in_the_middle_is_heard_of_at_once() {
        for drops_relay in [false, true] {
            let (client, near) = duplex(1000);
            let (one, mut tunnel) = duplex(4 * WINDOW);
            let relay = tokio::spawn(relay(near, one));
            tunnel.write_all(&header(DATA, 3)).await.expect("writes");
            if drops_relay {
                relay.abort();
            } else {
                drop(client);
            }
            tunnel.write_all(b"abc").await.expect("writes");
            let mut rest = Vec::new();
            let end = timeout(Duration::from_secs(5), tunnel.read_to_end(&mut rest)).await;
            end.expect("no goodbye is waited for").expect("reads");
        }
    }

    /// A program that ended without reading its input: what it said is still on its way.
    #[tokio::test]
    async fn who_takes_no_more_is_heard_to_the_end() {
        let (mut client, near) = duplex(1000);
        let (one, other) = duplex(7777);
        // One that refuses what is written to it, and says something meanwhile.
        let said = pattern(3 * WINDOW + 17);
        let (mut program, says) = duplex(1000);
        let far = tokio::io::join(says, Refuses);
        tokio::spawn(relay(near, one));
        let relay = tokio::spawn(relay(far, other));
        client.write_all(b"for nobody").await.expect("writes");
        let (client_reader, mut client_writer) = tokio::io::split(client);
        let flood = tokio::spawn(async move {
            let bytes = pattern(WINDOW);
            while client_writer.write_all(&bytes).await.is_ok() {}
        });
        let saying = said.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            program.write_all(&saying).await.expect("writes");
        });
        let mut heard = Vec::new();
        let mut client_reader = client_reader;
        let end = timeout(
            // Only so that it ends if it hangs: a busy computer takes its time.
            Duration::from_secs(60),
            client_reader.read_to_end(&mut heard),
        );
        end.await.expect("in time").expect("reads");
        assert!(heard == said);
        relay.await.expect("no panic").expect("all was carried");
        let flood = timeout(Duration::from_secs(5), flood).await;
        flood.expect("nobody holds it").expect("no panic");
    }

    struct Refuses;

    impl AsyncWrite for Refuses {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &[u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    /// What it said is not lost because its input ended too, after it was refused.
    #[tokio::test]
    async fn who_takes_no_more_is_heard_after_its_input_ended() {
        let (one, mut tunnel) = duplex(4 * WINDOW);
        let (mut program, says) = duplex(1000);
        let relay = tokio::spawn(relay(tokio::io::join(says, Refuses), one));
        tunnel.write_all(&header(DATA, 3)).await.expect("writes");
        tunnel.write_all(b"abc").await.expect("writes");
        tunnel.write_all(&header(END, 0)).await.expect("writes");
        tokio::time::sleep(Duration::from_millis(50)).await;
        program.write_all(b"the last").await.expect("writes");
        drop(program);
        let mut came = [0; HEADER + 8 + HEADER];
        tunnel.read_exact(&mut came).await.expect("all of it");
        assert_eq!(came[HEADER..HEADER + 8], *b"the last");
        assert_eq!(came[HEADER + 8], END);
        relay.await.expect("no panic").expect("all was carried");
    }

    /// A server that resets its connection has not broken the tunnel.
    #[tokio::test]
    async fn whose_connection_broke_is_told() {
        struct Resets;
        impl AsyncRead for Resets {
            fn poll_read(
                self: Pin<&mut Self>,
                _: &mut Context<'_>,
                _: &mut tokio::io::ReadBuf<'_>,
            ) -> Poll<io::Result<()>> {
                Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()))
            }
        }
        let (mut client, near) = duplex(1000);
        let (one, other) = duplex(777);
        let nearer = tokio::spawn(relay(near, one));
        let far = relay(tokio::io::join(Resets, tokio::io::sink()), other);
        let far = timeout(Duration::from_secs(5), far).await.expect("in time");
        assert!(far.is_err());
        let end = timeout(Duration::from_secs(5), client.read(&mut [0; 9])).await;
        assert_eq!(end.expect("at once").expect("an end"), 0);
        let error = nearer.await.expect("no panic").expect_err("cut short");
        assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
    }

    /// A writer that keeps what it was given until it is told to send it, as TLS may.
    struct Keeps {
        kept: Vec<u8>,
        to: DuplexStream,
    }

    impl AsyncWrite for Keeps {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.kept.extend_from_slice(bytes);
            Poll::Ready(Ok(bytes.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            let Self { kept, to } = self.get_mut();
            while !kept.is_empty() {
                let sent = ready!(Pin::new(&mut *to).poll_write(cx, kept))?;
                kept.drain(..sent);
            }
            Pin::new(to).poll_flush(cx)
        }

        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            ready!(self.as_mut().poll_flush(cx))?;
            Pin::new(&mut self.to).poll_shutdown(cx)
        }
    }

    #[tokio::test]
    async fn nothing_is_kept_back_while_it_waits_for_more() {
        let sent = pattern(50_000);
        // With `join`, and with the plain side of a relay.
        for relays in [false, true] {
            let (to, mut client) = duplex(1000);
            let (_open, says) = duplex(10);
            let keeps = tokio::io::join(
                says,
                Keeps {
                    kept: Vec::new(),
                    to,
                },
            );
            let (mut server, one) = duplex(100_000);
            if relays {
                tokio::spawn(relay(keeps, one));
                for bytes in sent.chunks(CHUNK) {
                    let header = header(DATA, bytes.len() as u32);
                    server.write_all(&header).await.expect("writes");
                    server.write_all(bytes).await.expect("writes");
                }
            } else {
                tokio::spawn(join(one, keeps));
                server.write_all(&sent).await.expect("writes");
            }
            let mut came = vec![0; sent.len()];
            let all = timeout(Duration::from_secs(5), client.read_exact(&mut came)).await;
            all.expect("all of it, with the connection still open")
                .expect("reads");
            assert!(came == sent);
        }
    }

    /// As on Windows, where the launcher carries the tunnel between two kinds of sockets.
    #[tokio::test]
    async fn the_way_that_works_is_finished_after_the_other_failed() {
        let (mut far, one) = duplex(100);
        let (other, mut near) = duplex(100_000);
        let joined = tokio::spawn(join(one, other));
        let sent = pattern(50_000);
        near.write_all(b"for nobody").await.expect("writes");
        // More than fits, so the most of it is still to come when its reader begins.
        let writing = async {
            far.write_all(&sent).await.expect("writes");
            drop(far);
        };
        writing.await;
        near.write_all(&[0; 1000]).await.expect("is taken");
        let mut came = Vec::new();
        near.read_to_end(&mut came).await.expect("reads");
        assert!(came == sent);
        drop(near);
        let ended = timeout(Duration::from_secs(5), joined).await;
        ended.expect("in time").expect("no panic");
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

    /// Takes so many bytes, and then has no room for more, but still stands.
    struct Full {
        tunnel: DuplexStream,
        room: usize,
    }

    impl AsyncRead for Full {
        fn poll_read(
            mut self: Pin<&mut Self>,
            context: &mut Context<'_>,
            buffer: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut self.tunnel).poll_read(context, buffer)
        }
    }

    impl AsyncWrite for Full {
        fn poll_write(
            mut self: Pin<&mut Self>,
            context: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<io::Result<usize>> {
            if self.room == 0 {
                return Poll::Ready(Err(io::Error::other("no buffer space")));
            }
            let some = bytes.len().min(self.room);
            let written = ready!(Pin::new(&mut self.tunnel).poll_write(context, &bytes[..some]))?;
            self.room -= written;
            Poll::Ready(Ok(written))
        }

        fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.tunnel).poll_flush(context)
        }

        fn poll_shutdown(
            mut self: Pin<&mut Self>,
            context: &mut Context<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut self.tunnel).poll_shutdown(context)
        }
    }

    /// The other end would take whatever came next for the rest of the frame.
    #[tokio::test]
    async fn nothing_follows_half_a_frame() {
        let (mut client, near) = duplex(1000);
        let (one, mut other) = duplex(4 * WINDOW);
        let room = HEADER + 3;
        let relay = tokio::spawn(relay(near, Full { tunnel: one, room }));
        client.write_all(b"abcdef").await.expect("writes");
        let error = timeout(Duration::from_secs(5), relay)
            .await
            .expect("does not wait for a tunnel that stands")
            .expect("no panic")
            .expect_err("cut short");
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        let mut came = Vec::new();
        timeout(Duration::from_secs(5), other.read_to_end(&mut came))
            .await
            .expect("the tunnel ends")
            .expect("reads");
        assert_eq!(came, [&header(DATA, 6)[..], b"abc"].concat());
    }

    /// Without its credit the other end would wait forever.
    #[tokio::test]
    async fn credit_that_does_not_go_ends_the_connection() {
        let (mut client, near) = duplex(WINDOW);
        let (one, mut tunnel) = duplex(4 * WINDOW);
        let relay = tokio::spawn(relay(
            near,
            Full {
                tunnel: one,
                room: 0,
            },
        ));
        let mut frame = header(DATA, CHUNK as u32).to_vec();
        frame.resize(HEADER + CHUNK, 7);
        for _ in 0..CREDIT_STEP / CHUNK {
            tunnel.write_all(&frame).await.expect("writes");
        }
        let mut got = vec![0; CREDIT_STEP];
        client.read_exact(&mut got).await.expect("reads");
        let error = timeout(Duration::from_secs(5), relay)
            .await
            .expect("does not go on without credit")
            .expect("no panic")
            .expect_err("cut short");
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[tokio::test]
    async fn refuses_more_than_its_window() {
        let (mut client, near) = duplex(10);
        let (one, mut tunnel) = duplex(4 * WINDOW);
        let relay = tokio::spawn(relay(near, one));
        let mut frame = header(DATA, CHUNK as u32).to_vec();
        frame.resize(HEADER + CHUNK, 7);
        for _ in 0..=WINDOW / CHUNK {
            tunnel.write_all(&frame).await.expect("writes");
        }
        // Its error waits behind bytes nobody read yet.
        tokio::spawn(async move { client.read_to_end(&mut Vec::new()).await });
        assert!(relay.await.expect("no panic").is_err());
    }
}
