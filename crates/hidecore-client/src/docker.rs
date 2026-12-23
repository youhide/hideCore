//! A Docker engine's API, over its Unix socket: blocking, one connection
//! for each request, with bodies streamed both ways.
//!
//! The engine may be hideCore's or, for `hidecore migrate`, another. Asking
//! for one API version, no newer than [`API`], gets the same answers from all
//! of them.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::socket::Socket;

/// The newest API used: Docker 28's. From 1.52 on, `/system/df` answers in
/// another shape.
const API: (u32, u32) = (1, 51);

/// How long an engine has to answer the first request: hideCore's may have
/// to boot its VM first.
const FIRST_ANSWER: Duration = Duration::from_secs(60);

#[derive(Clone, Debug)]
pub struct Engine {
    socket: PathBuf,
    api: (u32, u32),
}

/// What a request carries.
pub enum Payload<'a> {
    Nothing,
    Json(&'a Value),
    /// A tar of unknown length.
    Tar(&'a mut dyn Read),
}

impl Engine {
    /// Connects to the engine behind `socket`, which must answer.
    pub fn connect(socket: &Path) -> io::Result<Self> {
        let mut engine = Self {
            socket: socket.to_path_buf(),
            api: API,
        };
        let version =
            parse(engine.exchange("GET", "/version", Payload::Nothing, Some(FIRST_ANSWER))?)?;
        let newest = api_version(&version["ApiVersion"]).unwrap_or(API);
        let oldest = api_version(&version["MinAPIVersion"]).unwrap_or(newest);
        engine.api = API.min(newest).max(oldest);
        Ok(engine)
    }

    /// Tells two engines apart, whatever sockets they are reached through.
    pub fn id(&self) -> io::Result<String> {
        Ok(text(&self.get("/info", &[])?["ID"]))
    }

    pub fn get(&self, path: &str, query: &[(&str, &str)]) -> io::Result<Value> {
        parse(self.stream("GET", path, query, Payload::Nothing)?)
    }

    /// [`Self::get`], given up when the engine is silent for `timeout`.
    pub fn get_within(
        &self,
        path: &str,
        query: &[(&str, &str)],
        timeout: Duration,
    ) -> io::Result<Value> {
        let target = self.target(path, query);
        parse(self.exchange("GET", &target, Payload::Nothing, Some(timeout))?)
    }

    /// [`Self::get`], with `None` for what does not exist.
    pub fn find(&self, path: &str) -> io::Result<Option<Value>> {
        match self.get(path, &[]) {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn post(&self, path: &str, query: &[(&str, &str)], body: Payload) -> io::Result<Value> {
        parse(self.stream("POST", path, query, body)?)
    }

    pub fn delete(&self, path: &str, query: &[(&str, &str)]) -> io::Result<()> {
        parse(self.stream("DELETE", path, query, Payload::Nothing)?).map(drop)
    }

    /// Runs a request whose answer is a log of JSON lines, to its end: such
    /// an answer starts as a success and reports its failure on the way.
    pub fn follow(&self, path: &str, query: &[(&str, &str)], body: Payload) -> io::Result<()> {
        self.follow_while(path, query, body, || true)
    }

    /// [`Self::follow`], given up at the first line for which `on` says no.
    pub fn follow_while(
        &self,
        path: &str,
        query: &[(&str, &str)],
        body: Payload,
        mut on: impl FnMut() -> bool,
    ) -> io::Result<()> {
        for line in BufReader::new(self.stream("POST", path, query, body)?).lines() {
            let line = line?;
            if !on() {
                return Err(io::Error::other("stopped"));
            }
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(error) = message["error"].as_str() {
                return Err(io::Error::other(error.to_owned()));
            }
        }
        Ok(())
    }

    /// The answer's body, once the engine accepted the request.
    pub fn stream(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        body: Payload,
    ) -> io::Result<Body> {
        self.exchange(method, &self.target(path, query), body, None)
    }

    /// Sends a tar, which may take long, and so may the engine with it before it answers.
    /// `open` gets what ends the request from another thread.
    pub fn send(
        &self,
        path: &str,
        query: &[(&str, &str)],
        tar: &mut dyn Read,
        open: impl FnOnce(Stopper) -> io::Result<()>,
    ) -> io::Result<Body> {
        let stream = self.open()?;
        open(Stopper(stream.try_clone()?))?;
        self.exchange_on(stream, "POST", &self.target(path, query), Payload::Tar(tar))
    }

    /// Attaches to a container: its framed output, and its input.
    pub fn attach(&self, container: &str, stdin: bool) -> io::Result<(Frames, Socket)> {
        let mut query = vec![("stream", "1"), ("stdout", "1"), ("stderr", "1")];
        if stdin {
            query.push(("stdin", "1"));
        }
        let target = self.target(&format!("/containers/{container}/attach"), &query);
        let mut stream = self.open()?;
        write!(
            stream,
            "POST {target} HTTP/1.1\r\nHost: docker\r\nConnection: Upgrade\r\n\
             Upgrade: tcp\r\nContent-Length: 0\r\n\r\n"
        )?;
        let input = stream.try_clone()?;
        let mut reader = BufReader::new(stream);
        let head = Head::read(&mut reader)?;
        // 101, or 200 from engines that skip the upgrade's ceremony.
        if head.status != 101 && head.status != 200 {
            return Err(refusal(head.status, head.body(reader)));
        }
        Ok((Frames::new(reader), input))
    }

    /// Turns a connection into one of another protocol: the bytes that came
    /// with the answer, and the socket.
    #[cfg(unix)]
    pub(crate) fn upgrade(&self, path: &str, protocol: &str) -> io::Result<(Vec<u8>, Socket)> {
        let mut stream = self.open()?;
        stream.set_read_timeout(Some(FIRST_ANSWER))?;
        write!(
            stream,
            "POST {} HTTP/1.1\r\nHost: docker\r\nConnection: Upgrade\r\n\
             Upgrade: {protocol}\r\nContent-Length: 0\r\n\r\n",
            self.target(path, &[])
        )?;
        let mut reader = BufReader::new(stream);
        let head = Head::read(&mut reader)?;
        if head.status != 101 {
            return Err(refusal(head.status, head.body(reader)));
        }
        let early = reader.buffer().to_vec();
        let stream = reader.into_inner();
        stream.set_read_timeout(None)?;
        Ok((early, stream))
    }

    fn target(&self, path: &str, query: &[(&str, &str)]) -> String {
        let mut target = format!("/v{}.{}{}", self.api.0, self.api.1, encode(path));
        for (index, (name, value)) in query.iter().enumerate() {
            target.push(if index == 0 { '?' } else { '&' });
            target.push_str(name);
            target.push('=');
            target.push_str(&encode(value));
        }
        target
    }

    fn open(&self) -> io::Result<Socket> {
        Socket::connect(&self.socket)
    }

    fn exchange(
        &self,
        method: &str,
        target: &str,
        body: Payload,
        timeout: Option<Duration>,
    ) -> io::Result<Body> {
        let stream = self.open()?;
        stream.set_read_timeout(timeout)?;
        self.exchange_on(stream, method, target, body)
    }

    fn exchange_on(
        &self,
        mut stream: Socket,
        method: &str,
        target: &str,
        body: Payload,
    ) -> io::Result<Body> {
        write!(
            stream,
            "{method} {target} HTTP/1.1\r\nHost: docker\r\nConnection: close\r\n"
        )?;
        let sent = match body {
            Payload::Nothing => stream.write_all(b"Content-Length: 0\r\n\r\n"),
            Payload::Json(value) => {
                let json = value.to_string();
                write!(
                    stream,
                    "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{json}",
                    json.len()
                )
            }
            Payload::Tar(tar) => {
                stream.write_all(
                    b"Content-Type: application/x-tar\r\nTransfer-Encoding: chunked\r\n\r\n",
                )?;
                send_chunks(tar, &mut stream)?
            }
        };
        let mut reader = BufReader::new(stream);
        let head = match (Head::read(&mut reader), sent) {
            (Ok(head), _) => head,
            // The engine hung up on the request without a word.
            (Err(_), Err(error)) | (Err(error), Ok(())) => return Err(error),
        };
        let status = head.status;
        let body = head.body(reader);
        // 304: it was as asked already, such as a container that runs.
        if (200..300).contains(&status) || status == 304 {
            Ok(body)
        } else {
            Err(refusal(status, body))
        }
    }
}

/// Sends `tar` in chunks. Failing to read it is the outer error, and leaves
/// the request unfinished, so the engine takes nothing for complete. Failing
/// to send it is the inner one: the engine may have answered why.
fn send_chunks(tar: &mut dyn Read, stream: &mut Socket) -> io::Result<io::Result<()>> {
    let mut buffer = vec![0; 256 * 1024];
    loop {
        let read = match tar.read(&mut buffer) {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        // An empty chunk ends the body, and so does the end of the tar.
        let sent = write!(stream, "{read:x}\r\n")
            .and_then(|()| stream.write_all(&buffer[..read]))
            .and_then(|()| stream.write_all(b"\r\n"));
        if read == 0 || sent.is_err() {
            return Ok(sent);
        }
    }
}

struct Head {
    status: u16,
    length: Option<u64>,
    chunked: bool,
}

impl Head {
    fn read(reader: &mut impl BufRead) -> io::Result<Self> {
        let malformed = || io::Error::new(io::ErrorKind::InvalidData, "not an HTTP answer");
        let mut head = Self {
            status: line(reader)?
                .split(' ')
                .nth(1)
                .and_then(|status| status.parse().ok())
                .ok_or_else(malformed)?,
            length: None,
            chunked: false,
        };
        loop {
            let line = line(reader)?;
            if line.is_empty() {
                return Ok(head);
            }
            let (name, value) = line.split_once(':').ok_or_else(malformed)?;
            if name.eq_ignore_ascii_case("content-length") {
                head.length = Some(value.trim().parse().map_err(|_| malformed())?);
            } else if name.eq_ignore_ascii_case("transfer-encoding") {
                head.chunked = value.trim().eq_ignore_ascii_case("chunked");
            }
        }
    }

    fn body(self, reader: BufReader<Socket>) -> Body {
        let left = if matches!(self.status, 204 | 304) {
            Left::Bytes(0)
        } else if self.chunked {
            Left::Chunk(0)
        } else {
            self.length.map_or(Left::UntilClosed, Left::Bytes)
        };
        Body { reader, left }
    }
}

/// One line, without its ending. The connection closing is an error.
fn line(reader: &mut impl BufRead) -> io::Result<String> {
    let mut line = String::new();
    reader.take(64 * 1024).read_line(&mut line)?;
    if !line.ends_with('\n') {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    line.truncate(line.trim_end_matches(['\r', '\n']).len());
    Ok(line)
}

/// An answer's body. An answer cut short is an error, never an early end.
pub struct Body {
    reader: BufReader<Socket>,
    left: Left,
}

impl Body {
    /// Ends the answer from another thread, however long the engine means to
    /// go on: the next read, or one that waits now, finds its end.
    pub fn stopper(&self) -> io::Result<Stopper> {
        self.reader.get_ref().try_clone().map(Stopper)
    }
}

/// Ends an answer when it is dropped; see [`Body::stopper`].
#[derive(Debug)]
pub struct Stopper(pub(crate) Socket);

impl Drop for Stopper {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

enum Left {
    /// This much of the body.
    Bytes(u64),
    /// This much of the current chunk; at 0, another one comes.
    Chunk(u64),
    UntilClosed,
}

impl Read for Body {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if let Left::Chunk(0) = self.left {
            let size = line(&mut self.reader)?;
            let size = size.split(';').next().unwrap_or_default().trim();
            let size = u64::from_str_radix(size, 16)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not a chunk"))?;
            if size == 0 {
                self.left = Left::Bytes(0);
            } else {
                self.left = Left::Chunk(size);
            }
        }
        let (Left::Bytes(left) | Left::Chunk(left)) = &mut self.left else {
            return self.reader.read(buffer);
        };
        if *left == 0 {
            return Ok(0);
        }
        let most = buffer
            .len()
            .min(usize::try_from(*left).unwrap_or(usize::MAX));
        let read = self.reader.read(&mut buffer[..most])?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        *left -= read as u64;
        if matches!(self.left, Left::Chunk(0)) {
            line(&mut self.reader)?;
        }
        Ok(read)
    }
}

/// A container's output, in Docker's frames: a byte for the stream, three
/// of padding, the length in four, and the payload.
pub struct Frames<R = BufReader<Socket>> {
    reader: R,
}

impl<R: BufRead> Frames<R> {
    pub fn new(reader: R) -> Self {
        Self { reader }
    }

    /// Hands every payload to `sink`, with whether it is the standard error,
    /// until the output ends.
    pub fn read(mut self, mut sink: impl FnMut(bool, &[u8]) -> io::Result<()>) -> io::Result<()> {
        let mut buffer = vec![0; 256 * 1024];
        loop {
            if self.reader.fill_buf()?.is_empty() {
                return Ok(());
            }
            let mut header = [0; 8];
            self.reader.read_exact(&mut header)?;
            let mut left = u32::from_be_bytes(header[4..].try_into().expect("four bytes")) as usize;
            while left > 0 {
                let most = left.min(buffer.len());
                let read = self.reader.read(&mut buffer[..most])?;
                if read == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                sink(header[0] == 2, &buffer[..read])?;
                left -= read;
            }
        }
    }
}

/// Ends a container's input, leaving its output open.
pub fn end_input(input: &Socket) -> io::Result<()> {
    match input.shutdown(Shutdown::Write) {
        // The container is gone already.
        Err(error) if error.kind() == io::ErrorKind::NotConnected => Ok(()),
        result => result,
    }
}

fn refusal(status: u16, body: Body) -> io::Error {
    let mut answer = String::new();
    let _ = body.take(64 * 1024).read_to_string(&mut answer);
    let message = serde_json::from_str::<Value>(&answer)
        .ok()
        .and_then(|value| value["message"].as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("the engine answered {status}: {}", answer.trim()));
    match status {
        404 => io::Error::new(io::ErrorKind::NotFound, message),
        _ => io::Error::other(message),
    }
}

/// The whole body as JSON; an empty one is null.
fn parse(mut body: Body) -> io::Result<Value> {
    let mut answer = Vec::new();
    body.read_to_end(&mut answer)?;
    if answer.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&answer).map_err(io::Error::other)
}

fn api_version(value: &Value) -> Option<(u32, u32)> {
    let (major, minor) = value.as_str()?.split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// A string field, empty when it is missing.
pub fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// Escapes what a path or a query value cannot hold.
fn encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/:@".contains(&byte) {
            encoded.push(byte.into());
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A body as an engine would send it.
    fn answer(bytes: &[u8]) -> io::Result<(u16, Body)> {
        let (mut engine, client) = Socket::pair()?;
        engine.write_all(bytes)?;
        drop(engine);
        let mut reader = BufReader::new(client);
        let head = Head::read(&mut reader)?;
        Ok((head.status, head.body(reader)))
    }

    fn read(bytes: &[u8]) -> io::Result<String> {
        let mut text = String::new();
        answer(bytes)?.1.read_to_string(&mut text)?;
        Ok(text)
    }

    #[test]
    fn bodies_end_where_they_say() {
        let sized = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello, and more";
        assert_eq!(read(sized).unwrap(), "hello");
        let chunked =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n1;x=y\r\n!\r\n0\r\n\r\n";
        assert_eq!(read(chunked).unwrap(), "hello!");
        assert_eq!(read(b"HTTP/1.0 200 OK\r\n\r\nall").unwrap(), "all");
        assert_eq!(read(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap(), "");
    }

    #[test]
    fn a_body_cut_short_is_an_error() {
        for cut in [
            &b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhel"[..],
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n",
            b"HTTP/1.1 200 OK\r\nContent-",
        ] {
            assert_eq!(
                read(cut).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof,
                "{}",
                String::from_utf8_lossy(cut)
            );
        }
    }

    #[test]
    fn a_refusal_says_what_the_engine_said() {
        let (status, body) = answer(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 27\r\n\r\n{\"message\":\"no such thing\"}",
        )
        .unwrap();
        let error = refusal(status, body);
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn output_comes_in_frames() {
        let (mut engine, client) = Socket::pair().unwrap();
        engine
            .write_all(b"\x01\0\0\0\0\0\0\x03tar\x02\0\0\0\0\0\0\x04oops\x01\0\0\0\0\0\0\x01!")
            .unwrap();
        drop(engine);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        Frames::new(BufReader::new(client))
            .read(|is_error, bytes| {
                if is_error { &mut err } else { &mut out }.extend_from_slice(bytes);
                Ok(())
            })
            .unwrap();
        assert_eq!((&out[..], &err[..]), (&b"tar!"[..], &b"oops"[..]));
    }

    #[test]
    fn names_are_escaped() {
        assert_eq!(encode("a/b:1@sha256:c"), "a/b:1@sha256:c");
        assert_eq!(encode("{\"a\": 1}&é"), "%7B%22a%22:%201%7D%26%C3%A9");
    }
}
