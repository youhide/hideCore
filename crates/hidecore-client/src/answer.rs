//! How much of an engine's answers is taken, and how long it may take. An engine is not
//! believed: one on another computer may answer for ever, on purpose or not, and what it
//! calls something is shown to the user (ADR 0039). The same holds for hideCore's own.

use std::io::{self, BufRead, Read, Write};
use std::time::{Duration, Instant};

use hidecore_platform::ipc::BlockingStream as Socket;
use serde_json::Value;

/// The most of an answer that is read whole: that of some 20,000 containers.
const MOST: u64 = 64 << 20;
/// How many values may be in it. The shortest take two bytes there and many times that here.
const MOST_VALUES: usize = 4_000_000;
/// The longest line of an answer that goes on in lines.
const LONGEST_LINE: u64 = 1 << 20;
/// How much of a name, a path or an error is kept.
const LONGEST_TEXT: usize = 4096;
/// How many of a kind a list has.
pub const MOST_ITEMS: usize = 10_000;

/// How long an engine may take to tell something.
pub const TELL: Duration = Duration::from_secs(60);
/// The same for what it looks at every file for, such as how large the volumes are.
pub const COUNT: Duration = Duration::from_secs(10 * 60);
/// How long it may take to do something, such as to stop a container that takes its time.
pub const DO: Duration = Duration::from_secs(10 * 60);

/// A connection, whose answer has to be over by a time.
pub struct Timed {
    pub socket: Socket,
    until: Option<(Instant, Duration)>,
}

impl Timed {
    pub fn new(socket: Socket, limit: Option<Duration>) -> Self {
        Self {
            socket,
            until: limit.map(|limit| (Instant::now() + limit, limit)),
        }
    }
}

impl Timed {
    /// Does what waits for the engine, for as long as there is time left. That is for all of
    /// it: one that takes or sends a byte now and then is late too.
    fn wait<T>(
        &mut self,
        allow: fn(&Socket, Option<Duration>) -> io::Result<()>,
        act: impl FnOnce(&mut Socket) -> io::Result<T>,
    ) -> io::Result<T> {
        let Some((until, limit)) = self.until else {
            return act(&mut self.socket);
        };
        let late = || {
            let limit = match limit.as_secs() {
                0 => format!("{} ms", limit.as_millis()),
                seconds if seconds > 60 => format!("{} minutes", seconds / 60),
                seconds => format!("{seconds} s"),
            };
            let error = format!("the engine did not answer within {limit}");
            io::Error::new(io::ErrorKind::TimedOut, error)
        };
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(late());
        }
        match allow(&self.socket, Some(left)) {
            // macOS answers so once the engine has closed the connection. What it said before
            // is still to be read, and nothing waits any more.
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {}
            allowed => allowed?,
        }
        act(&mut self.socket).map_err(|error| match error.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => late(),
            _ => error,
        })
    }
}

impl Read for Timed {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.wait(Socket::set_read_timeout, |socket| socket.read(buffer))
    }
}

impl Write for Timed {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.wait(Socket::set_write_timeout, |socket| socket.write(bytes))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// For an answer that did not come, to something that was to be done. It is not asked for
/// again: it may have been done.
pub fn unknown(error: io::Error) -> io::Error {
    let what = match error.kind() {
        io::ErrorKind::TimedOut => error.to_string(),
        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset => {
            "the engine hung up without an answer".to_owned()
        }
        _ => return error,
    };
    io::Error::new(
        error.kind(),
        format!("{what}, and may have done it all the same"),
    )
}

/// The whole of an answer as JSON; an empty one is null.
pub fn json(answer: impl Read) -> io::Result<Value> {
    let mut bytes = Vec::new();
    answer.take(MOST + 1).read_to_end(&mut bytes)?;
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    let values = bytes.iter().filter(|byte| b",[{".contains(byte)).count();
    if bytes.len() as u64 > MOST || values > MOST_VALUES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the engine answered with more than hideCore takes",
        ));
    }
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

/// The lines of an answer that goes on, without their ends.
pub struct Lines<R>(R);

pub fn lines<R: BufRead>(answer: R) -> Lines<R> {
    Lines(answer)
}

impl<R: BufRead> Iterator for Lines<R> {
    type Item = io::Result<Vec<u8>>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut line = Vec::new();
        let read = (&mut self.0)
            .take(LONGEST_LINE + 1)
            .read_until(b'\n', &mut line);
        match read {
            Err(error) => return Some(Err(error)),
            Ok(0) => return None,
            Ok(_) => {}
        }
        if line.len() as u64 > LONGEST_LINE {
            return Some(Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the engine answered with a longer line than hideCore takes",
            )));
        }
        while matches!(line.last(), Some(b'\n' | b'\r')) {
            line.pop();
        }
        Some(Ok(line))
    }
}

/// What an engine calls something: not endless, and [`marked`]. A name that this changes is
/// none that Docker allows, and nothing is found by it.
pub fn shown(text: &str) -> String {
    let mut end = text.len().min(LONGEST_TEXT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut shown = marked(&text[..end]);
    if end < text.len() {
        shown.push('…');
    }
    shown
}

/// A text to be shown, with those marks as text that would change how the rest looks.
pub fn marked(text: &str) -> String {
    let mut marked = String::with_capacity(text.len());
    for char in text.chars() {
        if is_mark(char) {
            marked.push_str(&format!("<U+{:04X}>", u32::from(char)));
        } else {
            marked.push(char);
        }
    }
    marked
}

/// Whether it is no character, but tells how others are shown: controls of terminals, and
/// those that turn the direction of a text around.
fn is_mark(char: char) -> bool {
    turns(char) || (char.is_control() && !matches!(char, '\n' | '\t'))
}

pub fn turns(char: char) -> bool {
    matches!(char, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use std::io::BufReader;

    use super::*;

    #[test]
    fn an_answer_has_an_end() {
        assert_eq!(json(&b""[..]).unwrap(), Value::Null);
        assert_eq!(json(&b"[1]"[..]).unwrap()[0], 1);
        // One that never ends is read no further than that.
        let mut endless = io::repeat(b' ');
        let error = json(&mut endless).unwrap_err();
        assert!(error.to_string().contains("more than hideCore takes"));
        // Few bytes, and a lot of memory.
        let many = format!("[0{}]", ",0".repeat(MOST_VALUES));
        assert!(json(many.as_bytes()).is_err());
    }

    #[test]
    fn a_line_has_an_end() {
        let read = |text: &'static [u8]| {
            let lines = lines(BufReader::new(text)).map(|line| line.unwrap());
            lines
                .map(|line| String::from_utf8(line).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(read(b"one\r\n\ntwo"), ["one", "", "two"]);
        let mut endless = lines(BufReader::new(io::repeat(b'x')));
        assert!(endless.next().unwrap().is_err());
        let whole = [vec![b'x'; LONGEST_LINE as usize - 1], vec![b'\n']].concat();
        assert!(lines(&whole[..]).next().unwrap().is_ok());
    }

    #[test]
    fn a_name_does_not_change_how_it_looks() {
        assert_eq!(shown("web-1 café 日本\tx"), "web-1 café 日本\tx");
        assert_eq!(shown("a\u{202e}gpj.exe"), "a<U+202E>gpj.exe");
        assert_eq!(shown("a\u{1b}[2J\u{7}"), "a<U+001B>[2J<U+0007>");
        let long = shown(&"é".repeat(LONGEST_TEXT));
        assert!(long.len() <= LONGEST_TEXT + 4 && long.ends_with('…'));
    }

    #[test]
    fn what_was_said_before_the_end_is_read() {
        let (ours, mut theirs) = Socket::pair().unwrap();
        theirs.write_all(b"[1]").unwrap();
        drop(theirs);
        let answer = json(Timed::new(ours, Some(TELL))).unwrap();
        assert_eq!(answer[0], 1);
    }

    #[cfg(unix)]
    #[test]
    fn one_that_sends_a_little_now_and_then_is_late_too() {
        let (ours, mut theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        std::thread::spawn(move || {
            while theirs.write_all(b" ").is_ok() {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let begin = Instant::now();
        let limit = Duration::from_millis(300);
        let error = json(Timed::new(ours, Some(limit))).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(error.to_string(), "the engine did not answer within 300 ms");
        assert!((limit..limit * 10).contains(&begin.elapsed()));
        assert!(
            unknown(error)
                .to_string()
                .ends_with("may have done it all the same")
        );
    }
}
