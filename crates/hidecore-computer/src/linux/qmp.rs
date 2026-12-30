//! QEMU's own way to be told what to do: a line of JSON for each thing, both ways.

use std::io::{self, BufRead, BufReader, IoSlice, Write};
use std::mem::MaybeUninit;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use serde::Deserialize;
use serde_json::{Value, json};

/// How long QEMU may take to answer. It does at once, but for its start.
const PATIENCE: Duration = Duration::from_secs(30);

/// Something that QEMU tells by itself.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Event {
    #[serde(rename = "event")]
    pub name: String,
    #[serde(default)]
    pub data: Value,
}

/// To one QEMU, from any thread.
#[derive(Clone)]
pub struct Qmp {
    asks: Arc<Mutex<Asks>>,
}

struct Asks {
    stream: UnixStream,
    answers: mpsc::Receiver<Result<Value, String>>,
}

impl Qmp {
    /// `stream` is the other end of QEMU's monitor. `tell` hears of its events, on a thread of
    /// its own, and last of `None`: QEMU says nothing more.
    pub fn new(
        stream: UnixStream,
        tell: impl Fn(Option<Event>) + Send + 'static,
    ) -> io::Result<Self> {
        let (say, answers) = mpsc::channel();
        let lines = BufReader::new(stream.try_clone()?);
        std::thread::spawn(move || {
            for line in lines.lines() {
                let Some(told) = line.ok().and_then(|line| read(&line)) else {
                    break;
                };
                match told {
                    Told::Event(event) => tell(Some(event)),
                    Told::Answer(answer) => {
                        let _ = say.send(answer);
                    }
                    Told::Other => {}
                }
            }
            tell(None);
        });
        let asks = Arc::new(Mutex::new(Asks { stream, answers }));
        let this = Self { asks };
        this.ask("qmp_capabilities", Value::Null)?;
        Ok(this)
    }

    /// Has QEMU do something, and waits for what it says to that.
    pub fn ask(&self, what: &str, with: Value) -> io::Result<Value> {
        self.ask_with(what, with, None)
    }

    /// Gives QEMU a socket, to be named in what it is asked next.
    pub fn give(&self, socket: &UnixStream, name: &str) -> io::Result<()> {
        self.ask_with("getfd", json!({ "fdname": name }), Some(socket))?;
        Ok(())
    }

    fn ask_with(&self, what: &str, with: Value, socket: Option<&UnixStream>) -> io::Result<Value> {
        let mut asks = self.asks.lock().expect("never poisoned");
        let mut asked = json!({ "execute": what });
        if !with.is_null() {
            asked["arguments"] = with;
        }
        let mut line = serde_json::to_vec(&asked)?;
        line.push(b'\n');
        let mut line = &line[..];
        if let Some(socket) = socket {
            // It comes with the first byte.
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
            let mut beside = SendAncillaryBuffer::new(&mut space);
            let sockets = [socket.as_fd()];
            beside.push(SendAncillaryMessage::ScmRights(&sockets));
            let first = [IoSlice::new(line)];
            let sent = sendmsg(&asks.stream, &first, &mut beside, SendFlags::NOSIGNAL)?;
            line = &line[sent..];
        }
        asks.stream.write_all(line)?;
        // It answers in the order it is asked in.
        match asks.answers.recv_timeout(PATIENCE) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(io::Error::other(error)),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err(io::Error::other("QEMU does not answer any more"))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(io::ErrorKind::BrokenPipe.into()),
        }
    }
}

enum Told {
    Event(Event),
    Answer(Result<Value, String>),
    /// Its greeting.
    Other,
}

/// `None`: that is not QEMU.
fn read(line: &str) -> Option<Told> {
    let mut value: Value = serde_json::from_str(line).ok()?;
    let told = if value.get("event").is_some() {
        Told::Event(serde_json::from_value(value).ok()?)
    } else if let Some(answer) = value.get_mut("return") {
        Told::Answer(Ok(answer.take()))
    } else if let Some(error) = value.get("error") {
        let why = error["desc"].as_str().unwrap_or("QEMU refuses").to_owned();
        Told::Answer(Err(why))
    } else {
        Told::Other
    };
    Some(told)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_asks_and_hears() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let qemu = std::thread::spawn(move || {
            let mut says = theirs.try_clone().unwrap();
            let mut hears = BufReader::new(theirs).lines();
            let mut next =
                || -> Value { serde_json::from_str(&hears.next().unwrap().unwrap()).unwrap() };
            writeln!(says, r#"{{"QMP":{{"version":{{}},"capabilities":[]}}}}"#).unwrap();
            assert_eq!(next(), json!({"execute": "qmp_capabilities"}));
            writeln!(says, r#"{{"return":{{}}}}"#).unwrap();
            assert_eq!(next(), json!({"execute": "one", "arguments": {"a": 1}}));
            // An event may come before the answer.
            writeln!(says, r#"{{"event":"RESET","data":{{"guest":true}}}}"#).unwrap();
            writeln!(says, r#"{{"event":"POWERDOWN"}}"#).unwrap();
            writeln!(says, r#"{{"return":{{"b":2}}}}"#).unwrap();
            next();
            writeln!(
                says,
                r#"{{"error":{{"class":"GenericError","desc":"no such"}}}}"#
            )
            .unwrap();
        });
        let (tell, told) = mpsc::channel();
        let qmp = Qmp::new(ours, move |event| {
            tell.send(event.map(|event| event.name)).unwrap()
        })
        .unwrap();
        assert_eq!(qmp.ask("one", json!({"a": 1})).unwrap(), json!({"b": 2}));
        assert_eq!(told.recv().unwrap().unwrap(), "RESET");
        assert_eq!(told.recv().unwrap().unwrap(), "POWERDOWN");
        let error = qmp.ask("two", Value::Null).unwrap_err();
        assert_eq!(error.to_string(), "no such");
        qemu.join().unwrap();
        assert_eq!(told.recv().unwrap(), None);
        assert!(qmp.ask("three", Value::Null).is_err());
    }
}
