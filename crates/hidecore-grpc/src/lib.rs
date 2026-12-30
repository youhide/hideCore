//! The least of gRPC that hideCore needs: one message out, a stream of them
//! back, over a connection that already is there. The app speaks it to
//! BuildKit, and the guest's agent to containerd (ADRs 0018 and 0020).

use std::io;

pub mod gate;

use prost::Message;
use prost::bytes::{Buf, Bytes, BytesMut};
use tokio::io::{AsyncRead, AsyncWrite};

/// The largest message that is taken.
const MOST: usize = 64 << 20;

/// A message with the five bytes gRPC puts before each.
fn frame(message: &impl Message) -> Bytes {
    let mut frame = vec![0];
    frame.extend((message.encoded_len() as u32).to_be_bytes());
    message
        .encode(&mut frame)
        .expect("a vector takes what it is given");
    frame.into()
}

/// A whole message, to be put before those of an answer: see [`gate::Verdict::PassAfter`].
pub fn message(message: &impl Message) -> Bytes {
    frame(message)
}

/// Takes the next whole message out of what came so far.
fn next_message<Answer: Message + Default>(came: &mut BytesMut) -> io::Result<Option<Answer>> {
    let Some(head) = came.first_chunk::<5>() else {
        return Ok(None);
    };
    let length = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if head[0] != 0 {
        return Err(io::Error::other("a compressed answer nobody asked for"));
    }
    if length > MOST {
        return Err(io::Error::other("a larger message than hideCore takes"));
    }
    if came.len() < 5 + length {
        return Ok(None);
    }
    came.advance(5);
    let message = came.split_to(length);
    Answer::decode(message).map(Some).map_err(io::Error::other)
}

/// How much may be on its way before we said that the last of it came. With HTTP/2's own
/// 64 KB, a connection to a server 100 ms away brings no more than that ten times a second.
const WINDOW: u32 = 1024 * 1024;

/// Makes a call of `path` (`/package.Service/Method`) on a connection of its
/// own, and gives each message of the answer to `on` until it says that this
/// was enough. Runs inside a tokio runtime.
pub async fn call<Answer: Message + Default>(
    connection: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    path: &str,
    headers: &[(&str, &str)],
    request: &impl Message,
    mut on: impl FnMut(Answer) -> bool,
) -> io::Result<()> {
    let body = frame(request);
    let (requests, connection) = h2::client::Builder::new()
        .initial_window_size(WINDOW)
        .initial_connection_window_size(WINDOW)
        .handshake(connection)
        .await
        .map_err(io::Error::other)?;
    // It ends with the requests, dropped at the end of the call.
    tokio::spawn(connection);
    let mut requests = requests.ready().await.map_err(io::Error::other)?;
    let mut request = http::Request::post(format!("http://localhost{path}"))
        .header("content-type", "application/grpc")
        .header("te", "trailers");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let request = request.body(()).map_err(io::Error::other)?;
    let (answer, mut sending) = requests
        .send_request(request, false)
        .map_err(io::Error::other)?;
    sending.send_data(body, true).map_err(io::Error::other)?;

    let answer = answer.await.map_err(io::Error::other)?;
    if !answer.status().is_success() {
        return Err(io::Error::other(format!(
            "the service answered {}",
            answer.status()
        )));
    }
    // A failure without a body comes with the first headers.
    outcome(answer.headers())?;
    let mut answer = answer.into_body();
    let mut came = BytesMut::new();
    while let Some(data) = answer.data().await {
        let data = data.map_err(io::Error::other)?;
        came.extend_from_slice(&data);
        answer
            .flow_control()
            .release_capacity(data.len())
            .map_err(io::Error::other)?;
        while let Some(message) = next_message(&mut came)? {
            if !on(message) {
                return Ok(());
            }
        }
    }
    match answer.trailers().await.map_err(io::Error::other)? {
        Some(trailers) => outcome(&trailers),
        None => Err(io::ErrorKind::UnexpectedEof.into()),
    }
}

/// The end of a call, which gRPC writes in headers.
fn outcome(headers: &http::HeaderMap) -> io::Result<()> {
    const NOT_FOUND: &str = "5";
    let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    match text("grpc-status") {
        None | Some("0") => Ok(()),
        Some(status) => {
            let message = decoded(text("grpc-message").unwrap_or("it failed"));
            let kind = if status == NOT_FOUND {
                io::ErrorKind::NotFound
            } else {
                io::ErrorKind::Other
            };
            Err(io::Error::new(kind, message))
        }
    }
}

/// `%25` and the like, as gRPC writes what is not plain text.
fn decoded(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        let hex = after.get(..2).and_then(|hex| std::str::from_utf8(hex).ok());
        match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
            Some(byte) if *first == b'%' => {
                bytes.push(byte);
                rest = &after[2..];
            }
            _ => {
                bytes.push(*first);
                rest = after;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, PartialEq, Message)]
    struct Reference {
        #[prost(string, tag = "1")]
        reference: String,
    }

    #[test]
    fn messages_come_in_any_pieces() {
        let one = |reference: &str| Reference {
            reference: reference.into(),
        };
        let sent = [frame(&one("first")), frame(&one("")), frame(&one("third"))].concat();
        let mut came = BytesMut::new();
        let mut read = Vec::new();
        for byte in sent {
            came.extend_from_slice(&[byte]);
            while let Some(message) = next_message::<Reference>(&mut came).unwrap() {
                read.push(message.reference);
            }
        }
        assert_eq!(read, ["first", "", "third"]);
        assert!(came.is_empty());
        // One that is compressed, and one that would never end.
        for head in [[1, 0, 0, 0, 0], [0, 255, 0, 0, 0]] {
            let mut came = BytesMut::from(&head[..]);
            assert!(next_message::<Reference>(&mut came).is_err());
        }
    }

    #[test]
    fn failures_in_words() {
        let headers = |status: &'static str| {
            let mut headers = http::HeaderMap::new();
            headers.insert("grpc-status", http::HeaderValue::from_static(status));
            let message = http::HeaderValue::from_static("no ref: 100%25 %C3%A9 %zz");
            headers.insert("grpc-message", message);
            headers
        };
        assert!(outcome(&headers("0")).is_ok());
        assert!(outcome(&http::HeaderMap::new()).is_ok());
        let error = outcome(&headers("5")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(error.to_string(), "no ref: 100% é %zz");
        assert_eq!(
            outcome(&headers("2")).unwrap_err().kind(),
            io::ErrorKind::Other
        );
    }
}
