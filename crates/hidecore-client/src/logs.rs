//! A container's output as lines of plain text.

use std::sync::Arc;

use crate::answer::{marked, turns};
use crate::time::Time;

/// One line a container wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    pub text: String,
    /// When Docker read it from the container.
    pub time: Option<Time>,
    /// Whether it came from the standard error. A container with a terminal
    /// has only one stream.
    pub is_error: bool,
    /// Whose output it is, among several followed together.
    pub source: Arc<str>,
}

/// The longest line kept whole: a program that never ends its line must not
/// take the memory.
const LONGEST: usize = 64 * 1024;

/// Turns the bytes of both streams into lines, whatever pieces they come in.
#[derive(Clone, Debug)]
pub struct Lines {
    source: Arc<str>,
    /// Whether each line begins with its time, as Docker writes it.
    stamped: bool,
    /// The unfinished line of the standard output and of the standard error.
    partial: [Vec<u8>; 2],
}

/// Of bytes as the program wrote them.
impl Default for Lines {
    fn default() -> Self {
        Self {
            stamped: false,
            ..Self::new("".into())
        }
    }
}

impl Lines {
    /// Of a container's output asked for with `timestamps`.
    pub fn new(source: Arc<str>) -> Self {
        Self {
            source,
            stamped: true,
            partial: Default::default(),
        }
    }

    /// The lines that `bytes` finishes.
    pub fn push(&mut self, is_error: bool, bytes: &[u8]) -> Vec<LogLine> {
        let partial = &mut self.partial[usize::from(is_error)];
        let mut lines = Vec::new();
        for piece in bytes.split_inclusive(|byte| *byte == b'\n') {
            partial.extend_from_slice(piece);
            if piece.ends_with(b"\n") || partial.len() >= LONGEST {
                let bytes = std::mem::take(partial);
                lines.push(line(&bytes, is_error, &self.source, self.stamped));
            }
        }
        lines
    }

    /// What was left without an end, once the output is over.
    pub fn finish(mut self) -> Vec<LogLine> {
        [false, true]
            .into_iter()
            .filter(|is_error| !self.partial[usize::from(*is_error)].is_empty())
            .collect::<Vec<_>>()
            .into_iter()
            .map(|is_error| {
                line(
                    &std::mem::take(&mut self.partial[usize::from(is_error)]),
                    is_error,
                    &self.source,
                    self.stamped,
                )
            })
            .collect()
    }
}

/// A line, which when `stamped` is as Docker sends it with `timestamps`: the
/// time, a space, the text.
fn line(bytes: &[u8], is_error: bool, source: &Arc<str>, stamped: bool) -> LogLine {
    let stamped = bytes
        .iter()
        .take(if stamped { 40 } else { 0 })
        .position(|byte| *byte == b' ')
        .and_then(|space| {
            let time = Time::parse(std::str::from_utf8(&bytes[..space]).ok()?)?;
            Some((time, &bytes[space + 1..]))
        });
    let (time, text) = match stamped {
        Some((time, text)) => (Some(time), text),
        None => (None, bytes),
    };
    LogLine {
        text: plain(text),
        time,
        is_error,
        source: source.clone(),
    }
}

/// The text of a line without its ending and its terminal escapes (colors,
/// cursor moves, titles). Of a line rewritten in place, as progress bars do,
/// the last version.
fn plain(line: &[u8]) -> String {
    let line = String::from_utf8_lossy(line);
    let line = line.trim_end_matches(['\n', '\r']);
    let line = line.rsplit('\r').next().unwrap_or_default();
    let mut text = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(char) = chars.next() {
        match char {
            '\u{1b}' => match chars.next() {
                // CSI: parameters, then one final character.
                Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                // OSC: up to a bell or an escape and a backslash.
                Some(']') => {
                    while let Some(char) = chars.next() {
                        if char == '\u{7}' {
                            break;
                        }
                        if char == '\u{1b}' {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\t' => text.push_str("    "),
            char if char.is_control() => {}
            // The rest would read otherwise than it is.
            char if turns(char) => text.push_str(&marked(&char.to_string())),
            char => text.push(char),
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(lines: &[LogLine]) -> Vec<&str> {
        lines.iter().map(|line| line.text.as_str()).collect()
    }

    #[test]
    fn a_line_reads_as_it_is() {
        let line = "sum \u{202e}001\u{202c}\n";
        let lines = Lines::default().push(false, line.as_bytes());
        assert_eq!(texts(&lines), ["sum <U+202E>001<U+202C>"]);
    }

    #[test]
    fn lines_come_whole_from_any_pieces() {
        let mut lines = Lines::new("".into());
        assert!(lines.push(false, b"one, ").is_empty());
        let other = lines.push(true, b"an error\n");
        assert_eq!(texts(&other), ["an error"]);
        assert!(other[0].is_error);
        assert_eq!(
            texts(&lines.push(false, b"still one\ntwo\n\nthr")),
            ["one, still one", "two", ""]
        );
        assert_eq!(texts(&lines.finish()), ["thr"]);
    }

    #[test]
    fn a_character_split_in_two_survives() {
        let mut lines = Lines::new("".into());
        let bytes = "é\n".as_bytes();
        assert!(lines.push(false, &bytes[..1]).is_empty());
        assert_eq!(texts(&lines.push(false, &bytes[1..])), ["é"]);
    }

    #[test]
    fn the_time_is_apart_from_the_text() {
        let line = line(
            b"2026-12-21T21:52:20.5Z  10%\r 20%\n",
            false,
            &"".into(),
            true,
        );
        assert_eq!(line.time.unwrap().nanos, 500_000_000);
        assert_eq!(line.text, " 20%");
        // An empty line still has its time.
        let empty = super::line(b"2026-12-21T21:52:20Z \n", false, &"".into(), true);
        assert!(empty.time.is_some() && empty.text.is_empty());
    }

    #[test]
    fn terminal_escapes_are_left_out() {
        assert_eq!(plain(b"\x1b[1;32mok\x1b[0m\tdone\r\n"), "ok    done");
        assert_eq!(
            plain(b"\x1b]0;title\x07text\x1b]8;;x\x1b\\link"),
            "textlink"
        );
        assert_eq!(plain(b" 10%\r 50%\r100%\n"), "100%");
    }

    #[test]
    fn a_line_without_an_end_is_cut() {
        let mut lines = Lines::new("".into());
        assert_eq!(lines.push(false, &[b'a'; LONGEST + 1]).len(), 1);
    }
}
