//! Pieces of pictures: made on one side, and put together again on the other.

use std::io;

use crate::wire::BYTES;
use crate::{PIXELS, Part, SIDE};

/// Bytes of a pixel: blue, green, red, and how much it covers.
pub const PIXEL: usize = 4;

/// Pixels that somebody else has, such as a surface of the system's.
pub struct Pixels<'a> {
    pub bytes: &'a mut [u8],
    pub width: u32,
    pub height: u32,
    /// Bytes from one row to the next.
    pub stride: usize,
}

/// Appends a rectangle of the picture in `from` to `out`, smaller if that can be. `stride` is the bytes
/// from one row to the next.
///
/// # Panics
///
/// If the rectangle is not in the picture, is empty, or has more bytes than a message can.
pub fn pack(
    from: &[u8],
    stride: usize,
    [x, y, width, height]: [u32; 4],
    out: &mut Vec<u8>,
) -> Part {
    let (left, row) = (x as usize * PIXEL, width as usize * PIXEL);
    assert!(left + row <= stride, "it is in the picture");
    assert!((1..=BYTES).contains(&(row * height as usize)));
    let rows = from[y as usize * stride..].chunks(stride);
    let rows = rows.take(height as usize).map(|all| &all[left..][..row]);
    let plain: Vec<u8> = rows.flatten().copied().collect();
    assert_eq!(plain.len(), row * height as usize, "it is in the picture");
    let pixels = plain.as_chunks::<PIXEL>().0;
    let is_one_color = pixels.iter().all(|pixel| *pixel == pixels[0]);
    let less = if is_one_color {
        pixels[0].to_vec()
    } else {
        lz4_flex::block::compress(&plain)
    };
    let packed = !is_one_color && less.len() < plain.len();
    let bytes = if packed || is_one_color {
        &less
    } else {
        &plain
    };
    out.extend(bytes);
    Part {
        x,
        y,
        width,
        height,
        bytes: u32::try_from(bytes.len()).expect("short"),
        packed,
    }
}

/// Puts the parts of one message into a picture. Whatever they say, nothing is written outside of it.
pub fn put(parts: &[Part], mut bytes: &[u8], into: &mut Pixels) -> io::Result<()> {
    let mut room = Vec::new();
    for part in parts {
        let its = bytes.split_off(..part.bytes as usize);
        let its = its.ok_or_else(|| wrong("a part has more bytes than came"))?;
        let ends = |start: u32, length: u32, all: u32| {
            length > 0 && start.checked_add(length).is_some_and(|end| end <= all)
        };
        if !ends(part.x, part.width, into.width) || !ends(part.y, part.height, into.height) {
            return Err(wrong("a part is outside of its picture"));
        }
        let row = part.width as usize * PIXEL;
        let size = row * part.height as usize;
        let plain = unpack(its, part.packed, size, &mut room)?;
        let left = part.x as usize * PIXEL;
        let to = into.bytes[part.y as usize * into.stride..].chunks_mut(into.stride);
        for (to, from) in to.zip(plain.chunks(row)) {
            to[left..][..row].copy_from_slice(from);
        }
    }
    if bytes.is_empty() {
        Ok(())
    } else {
        Err(wrong("there are bytes of no part"))
    }
}

/// The `size` bytes that `bytes` stand for. `room` is where they are if there are fewer.
pub fn unpack<'a>(
    bytes: &'a [u8],
    packed: bool,
    size: usize,
    room: &'a mut Vec<u8>,
) -> io::Result<&'a [u8]> {
    if size > BYTES {
        return Err(wrong("a part is too large"));
    }
    if !packed {
        if let Ok(pixel) = <[u8; PIXEL]>::try_from(bytes) {
            // All are this one.
            room.resize(size, 0);
            room.as_chunks_mut().0.fill(pixel);
            return Ok(room);
        }
        return if bytes.len() == size {
            Ok(bytes)
        } else {
            Err(wrong("a part has not as many bytes as pixels"))
        };
    }
    room.resize(size, 0);
    match lz4_flex::block::decompress_into(bytes, room) {
        Ok(came) if came == size => Ok(room),
        Ok(_) => Err(wrong("a part has fewer pixels than it says")),
        Err(error) => Err(io::Error::new(io::ErrorKind::InvalidData, error)),
    }
}

/// Whether a picture may be this large, for whoever has its pixels elsewhere than in a [`Canvas`].
pub fn check(width: u32, height: u32) -> io::Result<()> {
    let is_side = |side| (1..=SIDE).contains(&side);
    if is_side(width) && is_side(height) && width * height <= PIXELS {
        Ok(())
    } else {
        Err(wrong("a picture is empty or too large"))
    }
}

/// A window's picture, on the side that gets it. Between [`Self::begin`] and the picture's end it is
/// neither the old one nor the new one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Canvas {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Canvas {
    /// For a [`Picture`](crate::FromGuest::Picture) of this size.
    pub fn begin(&mut self, width: u32, height: u32) -> io::Result<()> {
        if (width, height) == (self.width, self.height) {
            return Ok(());
        }
        check(width, height)?;
        let size = (width * height) as usize * PIXEL;
        self.pixels.clear();
        self.pixels.resize(size, 0);
        (self.width, self.height) = (width, height);
        Ok(())
    }

    /// For [`Parts`](crate::FromGuest::Parts) of it.
    pub fn put(&mut self, parts: &[Part], bytes: &[u8]) -> io::Result<()> {
        let stride = self.stride();
        let mut into = Pixels {
            bytes: &mut self.pixels,
            width: self.width,
            height: self.height,
            stride,
        };
        put(parts, bytes, &mut into)
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn stride(&self) -> usize {
        self.width as usize * PIXEL
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
}

fn wrong(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Half of it plain, half of it noise.
    fn picture(width: usize, height: usize) -> Vec<u8> {
        let mut noise = 1_u32;
        let pixels = (0..width * height).flat_map(|at| {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let plain = at < width * height / 2;
            if plain {
                [9, 8, 7, 255]
            } else {
                noise.to_be_bytes()
            }
        });
        pixels.collect()
    }

    #[test]
    fn a_picture_in_parts_is_the_same_picture() {
        let whole = picture(100, 70);
        let mut canvas = Canvas::default();
        canvas.begin(100, 70).unwrap();
        let (mut bytes, mut parts) = (Vec::new(), Vec::new());
        for (x, width) in [(0, 64), (64, 36)] {
            for (y, height) in [(0, 35), (35, 35)] {
                parts.push(pack(&whole, 400, [x, y, width, height], &mut bytes));
            }
        }
        canvas.put(&parts, &bytes).unwrap();
        assert!(canvas.pixels() == whole);
        // One color is one pixel.
        let shorter = parts.iter().filter(|part| part.bytes == PIXEL as u32);
        assert_eq!(shorter.count(), 2);
        assert!(bytes.len() < whole.len() * 6 / 10);

        // The next one begins as this one is, unless its size is another.
        canvas.begin(100, 70).unwrap();
        assert!(canvas.pixels() == whole);
        canvas.begin(70, 100).unwrap();
        assert!(canvas.pixels().iter().all(|byte| *byte == 0));
    }

    #[test]
    fn it_goes_into_rows_that_are_longer_than_the_picture() {
        let whole = picture(4, 4);
        let mut bytes = Vec::new();
        let part = pack(&whole, 16, [1, 1, 2, 2], &mut bytes);
        let mut to = vec![0; 20 * 4];
        let mut into = Pixels {
            bytes: &mut to,
            width: 4,
            height: 4,
            stride: 20,
        };
        put(&[part], &bytes, &mut into).unwrap();
        assert_eq!(to[24..32], whole[20..28]);
        assert_eq!(to[44..52], whole[36..44]);
        assert_eq!(to.iter().filter(|byte| **byte != 0).count(), 16);
    }

    #[test]
    fn nonsense_is_refused_and_writes_nothing_outside() {
        let mut whole = picture(8, 8);
        whole[127] = 9;
        let mut bytes = Vec::new();
        let good = pack(&whole, 32, [0, 0, 8, 4], &mut bytes);
        assert!(good.packed);
        let mut canvas = Canvas::default();
        canvas.begin(8, 8).unwrap();
        let with = |change: fn(&mut Part)| {
            let mut part = good;
            change(&mut part);
            part
        };
        let nonsense = [
            with(|part| part.x = 1),
            with(|part| part.x = u32::MAX),
            with(|part| part.y = 5),
            with(|part| (part.width, part.height) = (0, 0)),
            with(|part| part.height = 3),
            with(|part| part.height = 5),
            with(|part| part.packed = false),
            with(|part| part.bytes += 1),
            with(|part| part.bytes -= 1),
        ];
        for part in nonsense {
            assert!(canvas.put(&[part], &bytes).is_err(), "{part:?}");
        }
        canvas.put(&[good], &bytes).unwrap();

        for (width, height) in [(0, 5), (SIDE + 1, 1), (SIDE, SIDE), (u32::MAX, u32::MAX)] {
            assert!(Canvas::default().begin(width, height).is_err());
        }
        // Rows of a picture that is large enough, and more than one message has.
        let mut large = Canvas::default();
        large.begin(1024, 1024).unwrap();
        let part = Part {
            x: 0,
            y: 0,
            width: 1024,
            height: 1024,
            bytes: 4,
            packed: true,
        };
        assert!(large.put(&[part], &[0; 4]).is_err());
    }
}
