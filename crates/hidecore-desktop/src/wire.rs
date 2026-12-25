//! How messages are written: two numbers of four bytes each, the highest first, that say how long
//! the head and the bytes are, then the head, a message in JSON, then the bytes.

use std::io;

use serde::Serialize;
use serde::de::DeserializeOwned;

/// The longest head. A keyboard's is some ten thousand bytes.
pub const HEAD: usize = 256 << 10;

/// The most bytes that follow one. Short, so that no window keeps the others waiting.
pub const BYTES: usize = 256 << 10;

const LENGTHS: usize = 8;

/// Appends a message to `out`.
///
/// # Panics
///
/// If it is longer than the other side takes.
pub fn encode(message: &impl Serialize, bytes: &[u8], out: &mut Vec<u8>) {
    let start = out.len();
    out.extend([0; LENGTHS]);
    serde_json::to_writer(&mut *out, message).expect("messages are plain data");
    let head = out.len() - start - LENGTHS;
    assert!(head <= HEAD && bytes.len() <= BYTES, "a message is short");
    let length = |length: usize| u32::try_from(length).expect("short").to_be_bytes();
    out[start..][..4].copy_from_slice(&length(head));
    out[start + 4..][..4].copy_from_slice(&length(bytes.len()));
    out.extend(bytes);
}

/// Takes messages out of whatever arrives. It reads and writes nothing itself.
#[derive(Debug, Default)]
pub struct Decoder {
    came: Vec<u8>,
    /// How much of it was taken out already.
    done: usize,
}

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) {
        if self.done > 0 {
            self.came.drain(..std::mem::take(&mut self.done));
        }
        self.came.extend_from_slice(bytes);
    }

    /// The next message with its bytes, once all of it is here. After an error the stream is of no
    /// use anymore.
    pub fn take<M: DeserializeOwned>(&mut self) -> io::Result<Option<(M, &[u8])>> {
        let came = &self.came[self.done..];
        let Some((lengths, rest)) = came.split_first_chunk::<LENGTHS>() else {
            return Ok(None);
        };
        let [a, b, c, d, e, f, g, h] = *lengths;
        let head = u32::from_be_bytes([a, b, c, d]) as usize;
        let bytes = u32::from_be_bytes([e, f, g, h]) as usize;
        if head > HEAD || bytes > BYTES {
            let error = format!("a message of {head} and {bytes} bytes is too long");
            return Err(io::Error::new(io::ErrorKind::InvalidData, error));
        }
        if rest.len() < head + bytes {
            return Ok(None);
        }
        let message = serde_json::from_slice(&rest[..head])?;
        let start = self.done + LENGTHS + head;
        self.done = start + bytes;
        Ok(Some((message, &self.came[start..self.done])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;

    #[test]
    fn messages_come_out_as_they_went_in() {
        let part = Part {
            x: 64,
            y: 0,
            width: 2,
            height: 1,
            bytes: 8,
            packed: false,
        };
        let parts = FromGuest::Parts {
            window: 7,
            parts: vec![part],
        };
        let complete = FromGuest::Complete {
            window: 7,
            number: 1,
        };
        let mut all = Vec::new();
        encode(&parts, b"12345678", &mut all);
        encode(&complete, &[], &mut all);
        // However it is cut.
        for size in [1, 3, 11, all.len()] {
            let mut decoder = Decoder::default();
            let mut came = Vec::new();
            for piece in all.chunks(size) {
                decoder.push(piece);
                while let Some((message, bytes)) = decoder.take::<FromGuest>().unwrap() {
                    came.push((message, bytes.to_vec()));
                }
            }
            assert_eq!(
                came,
                [
                    (parts.clone(), b"12345678".to_vec()),
                    (complete.clone(), vec![])
                ]
            );
        }
    }

    #[test]
    fn what_is_too_long_or_nonsense_is_refused() {
        let long = u32::try_from(BYTES + 1).unwrap().to_be_bytes();
        let mut decoder = Decoder::default();
        decoder.push(&[[0, 0, 0, 2], long].concat());
        assert!(decoder.take::<FromGuest>().is_err());

        let mut decoder = Decoder::default();
        decoder.push(b"\0\0\0\x02\0\0\0\0no");
        assert!(decoder.take::<FromGuest>().is_err());
    }

    #[test]
    fn on_the_wire() {
        let json = |message: &FromScreen| serde_json::to_string(message).unwrap();
        let hello = FromScreen::Hello {
            version: VERSION,
            screens: vec![Screen {
                size: Size {
                    width: 1440,
                    height: 875,
                },
                scale: 2,
                rate: 60,
            }],
            keyboard: Keyboard {
                keys: vec![Key {
                    code: 18,
                    signs: [
                        Some(Sign::Writes('e')),
                        Some(Sign::Writes('E')),
                        Some(Sign::Dead('´')),
                        None,
                    ],
                    caps: true,
                }],
                delay: 500,
                rate: 30,
            },
        };
        assert_eq!(
            json(&hello),
            r#"{"type":"hello","version":1,"screens":[{"size":{"width":1440,"height":875},"scale":2,"rate":60}],"keyboard":{"keys":[{"code":18,"signs":[{"writes":"e"},{"writes":"E"},{"dead":"´"},null],"caps":true}],"delay":500,"rate":30}}"#
        );
        let at = FromScreen::Pointer {
            window: 1,
            pointer: Pointer::At { x: 10.5, y: 3.0 },
            time: 12,
        };
        assert_eq!(
            json(&at),
            r#"{"type":"pointer","window":1,"pointer":{"type":"at","x":10.5,"y":3.0},"time":12}"#
        );
        for message in [hello, at] {
            assert_eq!(
                serde_json::from_str::<FromScreen>(&json(&message)).unwrap(),
                message
            );
        }
    }
}
