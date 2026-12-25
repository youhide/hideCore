//! Named pipes that do what Unix sockets do for hideCore: see [`crate::ipc`].
//!
//! **One way ends first.** A pipe has no word for "that was all from me". One in message
//! mode has: an empty message, which the other end reads as nothing. Docker's own pipes
//! say it so too, and its command line listens for it. So our pipes are in message mode,
//! and nothing else ever writes an empty one. Both ends read message by message: who reads
//! such a pipe as bytes may get an empty one together with what came before it, and then
//! waits for ever. (Wine never does that, Windows does.) That a message has borders means
//! nothing else here.
//!
//! Docker's command line does read bytes, though it listens for the empty message. So a
//! [`Stream`] says it again and again until it is dropped.
//!
//! **Who may open them.** The user alone, from this computer. A name can be taken by any
//! program before hideCore begins, so a listener wants to be the first of its name, and
//! who connects to a pipe of hideCore's looks whether it is the user's.
//!
//! **Two at once.** While one thread reads another writes, and a third may end both. A
//! pipe that was not opened for overlapped calls does one after the other, so ours all are,
//! and [`BlockingStream`] waits for each.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::task::JoinHandle;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_NO_DATA,
    ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED,
    GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeInfo, PIPE_READMODE_MESSAGE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    SetNamedPipeHandleState, WaitNamedPipeW,
};
use windows_sys::Win32::System::Threading::{INFINITE, WaitForMultipleObjects};
use windows_sys::core::BOOL;

use super::handle::{Event, code, wide, worked};
use super::user::{self, Private};

const PIPES: &str = r"\\.\pipe\";
/// How the names of hideCore's own begin.
const OURS: &str = r"\\.\pipe\hidecore-";
/// As much of what was written waits for its reader, each way.
const ROOM: u32 = 64 << 10;
/// How long to wait where so many connect that the listener is not ready for one more.
const BUSY: Duration = Duration::from_secs(10);
/// How long who ends a connection waits to have said so.
const LAST_WORD: Duration = Duration::from_millis(100);

/// How soon to say again that this was all, and how long to wait at most before the next time.
const AGAIN: Duration = Duration::from_millis(20);
const AGAIN_AT_MOST: Duration = Duration::from_secs(5);

/// Whether an error says that the other end is gone.
fn is_gone(error: &io::Error) -> bool {
    matches!(
        code(error),
        Some(ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_PIPE_NOT_CONNECTED)
    )
}

/// What is said of writing to somebody who is gone, on every system.
fn gone(error: io::Error) -> io::Error {
    if is_gone(&error) {
        io::ErrorKind::BrokenPipe.into()
    } else {
        error
    }
}

/// What all that lead to one end have in common.
struct End {
    pipe: OwnedHandle,
    /// Whether an empty message can be said here.
    messages: bool,
    /// The other end said that nothing more comes.
    no_more: AtomicBool,
    /// This end said so.
    said_all: AtomicBool,
    /// This end is over both ways, for whoever waits for something too.
    over: Event,
    is_over: AtomicBool,
    /// That of a read, and that of a write.
    patience: Patience,
    write_patience: Patience,
    /// Held to write: what one writes is not to be among what another does.
    writing: Mutex<()>,
}

impl End {
    fn new(pipe: OwnedHandle) -> io::Result<Self> {
        let mut kind = 0;
        // SAFETY: the pipe is open, and the others may be left out.
        worked(unsafe {
            GetNamedPipeInfo(
                pipe.as_raw_handle(),
                &mut kind,
                null_mut(),
                null_mut(),
                null_mut(),
            )
        })?;
        let messages = kind & PIPE_TYPE_MESSAGE != 0;
        if messages {
            let mode = PIPE_READMODE_MESSAGE | PIPE_WAIT;
            // SAFETY: the pipe is open, and the others may be left out.
            worked(unsafe {
                SetNamedPipeHandleState(pipe.as_raw_handle(), &mode, null_mut(), null_mut())
            })?;
        }
        Ok(Self {
            pipe,
            messages,
            no_more: AtomicBool::new(false),
            said_all: AtomicBool::new(false),
            over: Event::new()?,
            is_over: AtomicBool::new(false),
            patience: Patience::default(),
            write_patience: Patience::default(),
            writing: Mutex::new(()),
        })
    }

    /// Does one overlapped call to its end, or for as long as `patience` says, or until
    /// this end is over.
    ///
    /// # Safety
    ///
    /// `begin` may do nothing but begin a call on the pipe that it is given, with the
    /// `OVERLAPPED` that it is given and memory that is there until this returns.
    unsafe fn carry(
        &self,
        patience: Option<Duration>,
        begin: impl FnOnce(HANDLE, *mut OVERLAPPED) -> BOOL,
    ) -> io::Result<usize> {
        let done = Event::new()?;
        let mut call = OVERLAPPED {
            // The lowest bit keeps the end of this call from tokio, if it has the pipe too.
            hEvent: done.raw().map_addr(|event| event | 1),
            ..OVERLAPPED::default()
        };
        let pipe = self.pipe.as_raw_handle();
        if begin(pipe, &mut call) == 0 {
            let error = io::Error::last_os_error();
            if !matches!(code(&error), Some(ERROR_IO_PENDING | ERROR_MORE_DATA)) {
                return Err(error);
            }
        }
        let patience = patience.map_or(INFINITE, |patience| {
            u32::try_from(patience.as_millis()).map_or(INFINITE - 1, |most| most.min(INFINITE - 1))
        });
        let mut moved = 0;
        // SAFETY: both events live until the end. The last call waits until the system has let
        // go of `call` and of the memory, whatever came of it: only then does this return.
        let (why, result) = unsafe {
            let why =
                WaitForMultipleObjects(2, [done.raw(), self.over.raw()].as_ptr(), 0, patience);
            if why != WAIT_OBJECT_0 {
                CancelIoEx(pipe, &call);
            }
            let result = worked(GetOverlappedResult(pipe, &call, &mut moved, 1));
            (why, result)
        };
        match result {
            Ok(()) => Ok(moved as usize),
            // The rest of the message is read next.
            Err(error) if code(&error) == Some(ERROR_MORE_DATA) => Ok(moved as usize),
            Err(error) if why != WAIT_OBJECT_0 && code(&error) == Some(ERROR_OPERATION_ABORTED) => {
                Err(if self.is_over.load(Ordering::SeqCst) {
                    io::ErrorKind::BrokenPipe.into()
                } else {
                    io::ErrorKind::TimedOut.into()
                })
            }
            Err(error) => Err(error),
        }
    }

    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        let over = || self.no_more.load(Ordering::SeqCst) || self.is_over.load(Ordering::SeqCst);
        if buffer.is_empty() || over() {
            return Ok(0);
        }
        let patience = self.patience.get();
        let len = u32::try_from(buffer.len()).unwrap_or(u32::MAX);
        // SAFETY: the buffer is borrowed until `carry` returns, and has `len` bytes.
        let read = unsafe {
            self.carry(patience, |pipe, call| {
                ReadFile(pipe, buffer.as_mut_ptr(), len, null_mut(), call)
            })
        };
        match read {
            // An empty message: that was all.
            Ok(0) => {
                self.no_more.store(true, Ordering::SeqCst);
                Ok(0)
            }
            Err(error) if is_gone(&error) || over() => Ok(0),
            read => read,
        }
    }

    fn write(&self, bytes: &[u8]) -> io::Result<usize> {
        // It would say that this was all.
        if bytes.is_empty() {
            return Ok(0);
        }
        let _alone = self.writing.lock().expect("never poisoned");
        if self.said_all.load(Ordering::SeqCst) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.put(bytes, self.write_patience.get())
    }

    fn put(&self, bytes: &[u8], patience: Option<Duration>) -> io::Result<usize> {
        let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        // SAFETY: the bytes are borrowed until `carry` returns, and are at least `len`.
        let written = unsafe {
            self.carry(patience, |pipe, call| {
                WriteFile(pipe, bytes.as_ptr(), len, null_mut(), call)
            })
        };
        written.map_err(gone)
    }

    /// Says that this was all, once.
    fn say_all(&self, patience: Option<Duration>) -> io::Result<()> {
        if self.said_all.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        if !self.messages {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "this pipe cannot end one way and stay open the other",
            ));
        }
        match self.put(&[], patience) {
            // Nobody is there to be told.
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            result => result.map(drop),
        }
    }

    fn finish(&self) {
        // The other end hears of it at once, not only when the last that leads here is gone.
        let _ = self.say_all(Some(LAST_WORD));
        self.is_over.store(true, Ordering::SeqCst);
        self.over.set();
        // Also what tokio waits for.
        // SAFETY: the pipe is open; without a call it means all that this process began.
        unsafe { CancelIoEx(self.pipe.as_raw_handle(), null_mut()) };
    }
}

/// How long to wait, in milliseconds; 0 is for ever.
#[derive(Default)]
struct Patience(AtomicU64);

impl Patience {
    fn get(&self) -> Option<Duration> {
        match self.0.load(Ordering::SeqCst) {
            0 => None,
            millis => Some(Duration::from_millis(millis)),
        }
    }

    fn set(&self, patience: Option<Duration>) {
        let millis = patience.map_or(0, |patience| {
            u64::try_from(patience.as_millis())
                .unwrap_or(u64::MAX)
                .max(1)
        });
        self.0.store(millis, Ordering::SeqCst);
    }
}

/// One end of a pipe, for whoever waits. Its clones lead to the same end.
pub struct BlockingStream(Arc<End>);

impl std::fmt::Debug for BlockingStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("BlockingStream").field(&self.0.pipe).finish()
    }
}

impl BlockingStream {
    pub fn connect(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let deadline = Instant::now() + BUSY;
        loop {
            match open(path) {
                Err(error) if is_busy(&error) && Instant::now() < deadline => {
                    let name = wide(path);
                    // SAFETY: the name ends with a zero. Whatever comes of it, the next try
                    // says how it is.
                    unsafe { WaitNamedPipeW(name.as_ptr(), 20) };
                }
                pipe => return Ok(Self(Arc::new(End::new(pipe?)?))),
            }
        }
    }

    /// Two ends of one connection.
    pub fn pair() -> io::Result<(Self, Self)> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = PathBuf::from(format!(
            "{OURS}pair-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let theirs = create(&path, true)?;
        let ours = open(&path)?;
        Ok((
            Self(Arc::new(End::new(ours)?)),
            Self(Arc::new(End::new(theirs)?)),
        ))
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self(self.0.clone()))
    }

    /// How long a read waits, of this and of its clones.
    pub fn set_read_timeout(&self, patience: Option<Duration>) -> io::Result<()> {
        self.0.patience.set(patience);
        Ok(())
    }

    /// The same for a write. What it was to write may be there in part after that.
    pub fn set_write_timeout(&self, patience: Option<Duration>) -> io::Result<()> {
        self.0.write_patience.set(patience);
        Ok(())
    }

    /// Ends one way or both, for its clones too and for what tokio made of one. Whoever
    /// waits to read here then reads the end.
    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        match how {
            Shutdown::Write => self.0.say_all(None),
            Shutdown::Read => {
                self.0.no_more.store(true, Ordering::SeqCst);
                Ok(())
            }
            Shutdown::Both => {
                self.0.finish();
                Ok(())
            }
        }
    }
}

impl Read for &BlockingStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }
}

impl Read for BlockingStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }
}

impl Write for &BlockingStream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Write for BlockingStream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn is_busy(error: &io::Error) -> bool {
    code(error) == Some(ERROR_PIPE_BUSY)
}

/// Opens the pipe at `path`, if there is one and it has a place free.
fn open(path: &Path) -> io::Result<OwnedHandle> {
    let text = path.to_string_lossy();
    // Any other path may be a file of the user's.
    if !starts_with(&text, PIPES) {
        return Err(io::ErrorKind::NotFound.into());
    }
    let name = wide(path);
    // Who listens may know who calls, and do nothing in their name.
    let flags = FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION;
    // SAFETY: the name ends with a zero, and the handle is new, and ours alone.
    let pipe = unsafe {
        let pipe = CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            flags,
            null_mut(),
        );
        if pipe == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(pipe)
    };
    if starts_with(&text, OURS) && !user::owns(pipe.as_handle())? {
        return Err(anothers(path));
    }
    Ok(pipe)
}

fn anothers(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{} belongs to another user", path.display()),
    )
}

/// The system does not tell capitals in these names.
fn starts_with(name: &str, begin: &str) -> bool {
    name.get(..begin.len())
        .is_some_and(|name| name.eq_ignore_ascii_case(begin))
}

/// A new place at `path` for one that connects. The `first` fails where the name is taken.
///
/// Another is a place in the pipe that is there, which has the rights that its first place
/// was made with. That may be somebody else's by now: the name is free once no place is
/// left, as when one could not be made and the last connection ended. Asking to be the
/// first again would not tell, since that fails beside our own connections too. So the
/// owner is looked at, which nobody else can make the user.
fn create(path: &Path, first: bool) -> io::Result<OwnedHandle> {
    let name = wide(path);
    let private = Private::new()?;
    let mut access = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        access |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    // SAFETY: the name ends with a zero, the attributes live until the call is over, and the
    // handle is new, and ours alone.
    let pipe = unsafe {
        let pipe = CreateNamedPipeW(
            name.as_ptr(),
            access,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            ROOM,
            ROOM,
            0,
            private.attributes(),
        );
        if pipe == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(pipe)
    };
    if user::owns(pipe.as_handle())? {
        Ok(pipe)
    } else {
        Err(anothers(path))
    }
}

/// tokio does not tell the two ends of a pipe apart, and takes either.
fn give(pipe: OwnedHandle) -> io::Result<NamedPipeServer> {
    // SAFETY: it is a pipe, opened for overlapped calls, and nobody else closes it.
    unsafe { NamedPipeServer::from_raw_handle(pipe.into_raw_handle()) }
}

/// One end of a pipe, for tokio.
pub struct Stream {
    pipe: Arc<NamedPipeServer>,
    /// What it has in common with the [`BlockingStream`]s that lead to the same end.
    end: Arc<End>,
    /// Says again that this was all, until this is dropped.
    again: Option<JoinHandle<()>>,
}

impl Stream {
    fn new(pipe: NamedPipeServer, end: Arc<End>) -> Self {
        Self {
            pipe: Arc::new(pipe),
            end,
            again: None,
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if let Some(again) = self.again.take() {
            again.abort();
        }
    }
}

/// Says again that this was all, as long as the other end is there. One that reads bytes, as
/// Docker's command line does, has not heard it if it was late: it took the empty message
/// together with what came before. Sooner or later one comes alone. Who did hear it reads no
/// more.
///
/// It has a clock of its own: nobody here may be reading meanwhile, if what the other end
/// says finds no room where it goes.
async fn say_again(pipe: Arc<NamedPipeServer>) {
    let mut wait = AGAIN;
    loop {
        tokio::time::sleep(wait).await;
        loop {
            // No room yet: what is there was not read.
            if pipe.writable().await.is_err() {
                return;
            }
            match pipe.try_write(&[]) {
                Ok(_) => break,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => return,
            }
        }
        wait = (wait * 2).min(AGAIN_AT_MOST);
    }
}

impl std::fmt::Debug for Stream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Stream").field(&self.pipe).finish()
    }
}

/// Hands a stream over to tokio.
pub fn adopt(stream: BlockingStream) -> io::Result<Stream> {
    let end = stream.0;
    Ok(Stream::new(give(end.pipe.try_clone()?)?, end))
}

pub async fn connect(path: &Path) -> io::Result<Stream> {
    let deadline = Instant::now() + BUSY;
    loop {
        match open(path) {
            Err(error) if is_busy(&error) && Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            pipe => return adopt(BlockingStream(Arc::new(End::new(pipe?)?))),
        }
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let Self { pipe, end, .. } = self.get_mut();
        let over = || end.no_more.load(Ordering::SeqCst) || end.is_over.load(Ordering::SeqCst);
        if buffer.remaining() == 0 || over() {
            return Poll::Ready(Ok(()));
        }
        let before = buffer.filled().len();
        let read = loop {
            if let Err(error) = ready!(pipe.poll_read_ready(cx)) {
                break Err(error);
            }
            match pipe.try_read_buf(buffer) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                read => break read.map(drop),
            }
        };
        match read {
            Ok(()) => {
                if buffer.filled().len() == before {
                    end.no_more.store(true, Ordering::SeqCst);
                }
                Poll::Ready(Ok(()))
            }
            Err(error) if is_gone(&error) || over() => Poll::Ready(Ok(())),
            Err(error) => Poll::Ready(Err(error)),
        }
    }
}

fn write(pipe: &NamedPipeServer, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
    loop {
        ready!(pipe.poll_write_ready(cx))?;
        match pipe.try_write(bytes) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            written => return Poll::Ready(written),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let Self { pipe, end, .. } = self.get_mut();
        // It would say that this was all.
        if bytes.is_empty() {
            return Poll::Ready(Ok(0));
        }
        if end.said_all.load(Ordering::SeqCst) {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        write(pipe, cx, bytes).map_err(gone)
    }

    /// tokio has what was written, and sees to it also after this is dropped.
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let Self { pipe, end, again } = self.get_mut();
        if end.said_all.load(Ordering::SeqCst) || !end.messages {
            return Poll::Ready(Ok(()));
        }
        let said = ready!(write(pipe, cx, &[]));
        end.said_all.store(true, Ordering::SeqCst);
        Poll::Ready(match said {
            Ok(_) => {
                *again = Some(tokio::spawn(say_again(pipe.clone())));
                Ok(())
            }
            // Nobody is there to be told.
            Err(error) if is_gone(&error) => Ok(()),
            Err(error) => Err(error),
        })
    }
}

pub struct Listener {
    path: PathBuf,
    /// The place for the next that connects. The name is free without any.
    next: Option<NamedPipeServer>,
}

impl Listener {
    /// Listens at `path`, and never beside another: that is another daemon, or somebody who
    /// wants to be taken for it.
    pub fn bind(path: &Path) -> io::Result<Self> {
        let first = create(path, true).map_err(|error| {
            if code(&error) == Some(ERROR_ACCESS_DENIED) {
                io::Error::other(format!(
                    "{} is taken: another hidecored is running",
                    path.display()
                ))
            } else {
                error
            }
        })?;
        Ok(Self {
            path: path.to_owned(),
            next: Some(give(first)?),
        })
    }

    pub async fn accept(&mut self) -> io::Result<Stream> {
        let next = match &self.next {
            Some(next) => next,
            None => self.next.insert(give(create(&self.path, false)?)?),
        };
        next.connect().await?;
        // The next place before this one is taken away.
        let new = create(&self.path, false).and_then(give);
        let pipe = match new {
            Ok(new) => self.next.replace(new),
            Err(_) => self.next.take(),
        };
        let pipe = pipe.expect("it was just connected");
        let end = End::new(pipe.as_handle().try_clone_to_owned()?)?;
        Ok(Stream::new(pipe, Arc::new(end)))
    }
}

/// Listens for whoever waits. Somebody who connects ends the wait.
pub struct BlockingListener {
    path: PathBuf,
    /// The place for the next that connects. The name is free without any.
    next: Option<End>,
}

impl BlockingListener {
    /// Listens at `path`, and never beside another.
    pub fn bind(path: &Path) -> io::Result<Self> {
        Ok(Self {
            path: path.to_owned(),
            next: Some(End::new(create(path, true)?)?),
        })
    }

    pub fn accept(&mut self) -> io::Result<BlockingStream> {
        let place = || End::new(create(&self.path, false)?);
        let next = match self.next.take() {
            Some(next) => next,
            None => place()?,
        };
        // SAFETY: it begins one call on the pipe, and needs no other memory.
        let came = unsafe { next.carry(None, |pipe, call| ConnectNamedPipe(pipe, call)) };
        // The next place before this one is taken away.
        self.next = place().ok();
        match came {
            // Somebody came before anybody waited, and may have left again.
            Err(error) if !matches!(code(&error), Some(ERROR_PIPE_CONNECTED | ERROR_NO_DATA)) => {
                Err(error)
            }
            _ => Ok(BlockingStream(Arc::new(next))),
        }
    }
}

/// A pipe is gone with its listener.
pub fn forget(_: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
        SE_KERNEL_OBJECT,
    };
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, SECURITY_ATTRIBUTES,
    };

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::super::handle::Local;
    use super::super::user::descriptor;
    use super::*;

    /// Who owns a pipe and who may open it.
    fn rights(pipe: &OwnedHandle) -> String {
        let mut descriptor = null_mut();
        // SAFETY: the pipe is open, and the others may be left out.
        let result = unsafe {
            GetSecurityInfo(
                pipe.as_raw_handle(),
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            )
        };
        assert_eq!(result, 0);
        written(&Local(descriptor))
    }

    /// A descriptor as the system writes it.
    fn written(descriptor: &Local) -> String {
        let (mut text, mut len) = (null_mut(), 0);
        // SAFETY: the descriptor is there, and the answer is freed once it was read.
        unsafe {
            worked(ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor.0,
                SDDL_REVISION_1,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut text,
                &mut len,
            ))
            .unwrap();
            let _text = Local(text.cast());
            let text = std::slice::from_raw_parts(text, len as usize);
            String::from_utf16_lossy(text)
                .trim_end_matches('\0')
                .to_owned()
        }
    }

    #[test]
    fn a_pipe_is_the_users_alone() {
        let id = user::id().unwrap();
        assert!(id.starts_with("S-1-"), "{id}");
        let path = format!(r"{OURS}rights-{}", std::process::id());
        let pipe = create(Path::new(&path), true).unwrap();
        // Its owner, and nobody else let in. The system has names of its own for some users,
        // so what is expected goes through it too.
        let expected = descriptor(&format!("O:{id}D:P(A;;FA;;;{id})")).unwrap();
        assert_eq!(rights(&pipe), written(&expected));
        assert!(user::owns(pipe.as_handle()).unwrap());
    }

    /// A pipe that everybody may open and add places to, and that is not the user's: its
    /// owner is the group of administrators, which one of them may say.
    fn not_ours(path: &str) -> Option<OwnedHandle> {
        let descriptor = descriptor("O:BAD:(A;;FA;;;WD)").unwrap();
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: 0,
        };
        let name = wide(path);
        // SAFETY: the name ends with a zero, the attributes live until the call is over, and
        // the handle is new, and ours alone.
        unsafe {
            let pipe = CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                ROOM,
                ROOM,
                0,
                &attributes,
            );
            (pipe != INVALID_HANDLE_VALUE).then(|| OwnedHandle::from_raw_handle(pipe))
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_name_that_somebody_took_meanwhile_is_not_shared() {
        let path = PathBuf::from(format!(r"{OURS}taken-{}", std::process::id()));
        let Some(theirs) = not_ours(path.to_str().unwrap()) else {
            // The runner is an administrator, and a test that never runs says nothing.
            assert!(std::env::var_os("CI").is_none(), "not an administrator");
            return;
        };
        // As after a place could not be made, and the last connection ended.
        let mut listener = Listener {
            path: path.clone(),
            next: None,
        };
        let accepted = tokio::time::timeout(BUSY, listener.accept()).await;
        let error = accepted.expect("it waits among them").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        // Nor does a client of ours talk to them.
        let error = BlockingStream::connect(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");

        // Once they are gone it goes on by itself.
        drop(theirs);
        let accepting = tokio::spawn(async move { listener.accept().await.map(drop) });
        let deadline = Instant::now() + BUSY;
        // The place is only there once the listener was asked.
        while let Err(error) = connect(&path).await {
            assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
            assert!(Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        accepting.await.unwrap().unwrap();
    }

    /// Docker's command line reads the pipe as bytes. It takes an empty message together with
    /// what waits before it, and is told nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn who_reads_late_and_as_bytes_hears_the_end_too() {
        let path = PathBuf::from(format!(r"{OURS}late-{}", std::process::id()));
        let mut listener = Listener::bind(&path).unwrap();
        let client = std::fs::File::options()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let mut server = listener.accept().await.unwrap();
        server.write_all(&[7; 1000]).await.unwrap();
        server.shutdown().await.unwrap();
        // The other way is still open, and is listened to.
        let listening = tokio::spawn(async move { server.read(&mut [0; 10]).await });

        let (tell, told) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            let mut buffer = [0; 4096];
            let data = (&client).read(&mut buffer).unwrap();
            let end = (&client).read(&mut buffer).unwrap();
            let _ = tell.send((data, end, client));
        });
        let told = tokio::time::timeout(BUSY, told).await;
        let (data, end, client) = told.expect("it waits for ever").unwrap();
        assert_eq!((data, end), (1000, 0));
        assert!(!listening.is_finished());
        // What it says after that still arrives.
        (&client).write_all(b"more").unwrap();
        assert_eq!(listening.await.unwrap().unwrap(), 4);
    }

    /// Nobody here reads what a client says while it finds no room where it goes.
    #[tokio::test(flavor = "multi_thread")]
    async fn who_reads_late_hears_the_end_though_nobody_listens() {
        let path = PathBuf::from(format!(r"{OURS}deaf-{}", std::process::id()));
        let mut listener = Listener::bind(&path).unwrap();
        let client = std::fs::File::options()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let mut server = listener.accept().await.unwrap();
        server.write_all(&[7; 1000]).await.unwrap();
        server.shutdown().await.unwrap();

        let (tell, told) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            let mut buffer = [0; 4096];
            let data = (&client).read(&mut buffer).unwrap();
            let end = (&client).read(&mut buffer).unwrap();
            let _ = tell.send((data, end));
        });
        let told = tokio::time::timeout(BUSY, told).await;
        assert_eq!(told.expect("it waits for ever").unwrap(), (1000, 0));
        drop(server);
    }

    #[test]
    fn our_names_whatever_their_capitals() {
        assert!(starts_with(r"\\.\PIPE\HideCore-docker-ana", OURS));
        assert!(!starts_with(r"\\.\pipe\docker_engine", OURS));
        assert!(!starts_with(r"\\.\pip", PIPES));
        assert!(!starts_with(r"\\.\pipé\x", PIPES));
    }
}
