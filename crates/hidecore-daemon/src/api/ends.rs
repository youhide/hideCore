//! A client may end its side of the connection and still wait for the answer, and one that
//! leaves ends it too. Docker tells the two apart, and stops what nobody waits for: so it
//! has to hear of that end while it answers, once it has all of the request.

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker, ready};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// The most that is read before anybody asks for it.
const AHEAD: usize = 1 << 10;

/// What both sides know of the client's end.
#[derive(Default)]
pub struct End {
    /// The client sends no more.
    came: AtomicBool,
    /// A request is not all on its way yet.
    asking: AtomicBool,
    /// The tasks of the client's connection and of the engine's.
    client: Waiting,
    engine: Waiting,
}

#[derive(Default)]
struct Waiting(Mutex<Option<Waker>>);

impl Waiting {
    fn wait(&self, context: &Context<'_>) {
        *self.0.lock().expect("never poisoned") = Some(context.waker().clone());
    }

    fn wake(&self) {
        if let Some(waiting) = self.0.lock().expect("never poisoned").take() {
            waiting.wake();
        }
    }
}

impl End {
    fn is_to_be_told(&self) -> bool {
        self.came.load(SeqCst) && !self.asking.load(SeqCst)
    }
}

/// Held by a request until all of it is on its way.
pub struct Asking(Arc<End>);

impl Asking {
    pub fn new(end: &Arc<End>) -> Self {
        end.asking.store(true, SeqCst);
        Self(end.clone())
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        self.0.asking.store(false, SeqCst);
        self.0.client.wake();
        self.0.engine.wake();
    }
}

struct Ahead<S> {
    stream: S,
    read: Vec<u8>,
    ended: bool,
}

/// The client's connection. Its end is looked for also while nobody reads.
pub struct Client<S>(Arc<Mutex<Ahead<S>>>);

impl<S: AsyncRead + Unpin> Client<S> {
    pub fn new(stream: S) -> Self {
        Self(Arc::new(Mutex::new(Ahead {
            stream,
            read: Vec::new(),
            ended: false,
        })))
    }

    /// Waits until the client ended its side. To be polled in the task that reads: only
    /// one of them hears that there is something.
    pub fn ended(&self, end: Arc<End>) -> impl Future<Output = ()> + use<S> {
        let ahead = self.0.clone();
        std::future::poll_fn(move |context| {
            end.client.wait(context);
            let mut ahead = ahead.lock().expect("never poisoned");
            if !ahead.ended {
                // Meanwhile it is read, and in larger pieces than here.
                if end.asking.load(SeqCst) {
                    return Poll::Pending;
                }
                if !ahead.read.is_empty() {
                    // Who takes that comes here again.
                    return Poll::Pending;
                }
                let mut buffer = [0; AHEAD];
                let mut buffer = ReadBuf::new(&mut buffer);
                let read = Pin::new(&mut ahead.stream).poll_read(context, &mut buffer);
                // An error is one for who reads next, too.
                let _ = ready!(read);
                if !buffer.filled().is_empty() {
                    ahead.read = buffer.filled().to_vec();
                    context.waker().wake_by_ref();
                    return Poll::Pending;
                }
                ahead.ended = true;
            }
            end.came.store(true, SeqCst);
            end.engine.wake();
            Poll::Ready(())
        })
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Client<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let mut ahead = self.0.lock().expect("never poisoned");
        if ahead.read.is_empty() {
            if ahead.ended {
                return Poll::Ready(Ok(()));
            }
            let before = buffer.filled().len();
            ready!(Pin::new(&mut ahead.stream).poll_read(context, buffer))?;
            ahead.ended = buffer.filled().len() == before && buffer.remaining() > 0;
            return Poll::Ready(Ok(()));
        }
        let length = ahead.read.len().min(buffer.remaining());
        buffer.put_slice(&ahead.read[..length]);
        ahead.read.drain(..length);
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Client<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let mut ahead = self.0.lock().expect("never poisoned");
        Pin::new(&mut ahead.stream).poll_write(context, bytes)
    }

    fn poll_flush(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut ahead = self.0.lock().expect("never poisoned");
        Pin::new(&mut ahead.stream).poll_flush(context)
    }

    fn poll_shutdown(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut ahead = self.0.lock().expect("never poisoned");
        Pin::new(&mut ahead.stream).poll_shutdown(context)
    }
}

/// The connection to the engine, which is told of the client's end.
pub struct Told<S> {
    stream: S,
    end: Arc<End>,
    /// Something is written, and not yet all of it on its way.
    writing: bool,
    told: bool,
}

impl<S> Told<S> {
    pub fn new(stream: S, end: Arc<End>) -> Self {
        Self {
            stream,
            end,
            writing: false,
            told: false,
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for Told<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if !self.told {
            self.end.engine.wait(context);
            if self.end.is_to_be_told() && !self.writing {
                // Where it fails, there is an end to be read below.
                self.told = Pin::new(&mut self.stream).poll_shutdown(context).is_ready();
            }
        }
        Pin::new(&mut self.stream).poll_read(context, buffer)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Told<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.writing = true;
        Pin::new(&mut self.stream).poll_write(context, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        let flushed = ready!(Pin::new(&mut self.stream).poll_flush(context));
        self.writing = false;
        if !self.told && self.end.is_to_be_told() {
            // That is done where it is read.
            context.waker().wake_by_ref();
        }
        Poll::Ready(flushed)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(context)
    }
}
