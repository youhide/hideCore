//! The picture of a computer's screen, and how it gets into a window of another size.

use std::io;
use std::ops::Range;

/// The longest side that is taken. What draws it is the system inside, whom nobody has to trust.
const SIDE: u32 = 16_384;

/// Part of a picture or of a window, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub fn all(width: u32, height: u32) -> Self {
        let (x, y) = (0, 0);
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// The smallest that has both in it.
    pub fn with(self, other: Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        let right = (self.x + self.width).max(other.x + other.width);
        let bottom = (self.y + self.height).max(other.y + other.height);
        Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }

    fn cut(self, width: u32, height: u32) -> Self {
        let (x, y) = (self.x.min(width), self.y.min(height));
        Self {
            x,
            y,
            width: self.width.min(width - x),
            height: self.height.min(height - y),
        }
    }

    fn columns(self) -> Range<usize> {
        self.x as usize..(self.x + self.width) as usize
    }

    fn rows(self) -> Range<usize> {
        self.y as usize..(self.y + self.height) as usize
    }
}

/// How the bytes of QEMU's pictures are to be read: where red, green and blue are in four of
/// them, taken as one number.
#[derive(Clone, Copy, Debug)]
struct Order([u32; 3]);

impl Order {
    /// By pixman's number for a format, of those with 8 bits for each color.
    fn of(format: u32) -> io::Result<Self> {
        let alpha = format >> 12 & 0xf;
        let kind = format >> 16 & 0xff;
        let is_plain = format >> 24 == 32 && format & 0xfff == 0x888 && matches!(alpha, 0 | 8);
        let order = match kind {
            2 => [16, 8, 0],
            3 => [0, 8, 16],
            8 => [8, 16, 24],
            9 => [24, 16, 8],
            _ => [0; 3],
        };
        if is_plain && order != [0; 3] {
            Ok(Self(order))
        } else {
            Err(wrong(&format!(
                "a picture in a format that is not known: {format:#x}"
            )))
        }
    }

    fn read(self, four: [u8; 4]) -> u32 {
        let pixel = u32::from_le_bytes(four);
        let [red, green, blue] = self.0.map(|at| pixel >> at & 0xff);
        red << 16 | green << 8 | blue
    }
}

/// The whole of it, each pixel as `0x00RRGGBB`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

impl Picture {
    /// Takes the place of what was there, and says what differs. A system that draws into two
    /// pictures in turns sends all of one each time, however little is new.
    pub fn replace(
        &mut self,
        [width, height]: [u32; 2],
        stride: u32,
        format: u32,
        bytes: &[u8],
    ) -> io::Result<Option<Rect>> {
        if !(1..=SIDE).contains(&width) || !(1..=SIDE).contains(&height) {
            return Err(wrong("a picture is empty or too large"));
        }
        let order = Order::of(format)?;
        let rows = rows(width, height, stride, bytes)?;
        let is_new = (self.width, self.height) != (width, height);
        if is_new {
            (self.width, self.height) = (width, height);
            self.pixels.clear();
            self.pixels.resize(width as usize * height as usize, 0);
        }
        let mut differs = None;
        let mut before = self.pixels.chunks_exact_mut(width as usize);
        for (before, (y, row)) in before.by_ref().zip((0..).zip(rows)) {
            let mut is_same = true;
            for (before, four) in before.iter_mut().zip(row.as_chunks().0) {
                let pixel = order.read(*four);
                is_same &= *before == pixel;
                *before = pixel;
            }
            if !is_same {
                let (first, _) = *differs.get_or_insert((y, y));
                differs = Some((first, y));
            }
        }
        if is_new {
            return Ok(Some(Rect::all(width, height)));
        }
        Ok(differs.map(|(first, last): (u32, u32)| Rect {
            y: first,
            height: last - first + 1,
            ..Rect::all(width, height)
        }))
    }

    /// Changes a part of it, which has to be in it.
    pub fn change(&mut self, at: Rect, stride: u32, format: u32, bytes: &[u8]) -> io::Result<()> {
        if at.cut(self.width, self.height) != at || at.width == 0 {
            return Err(wrong("a part is not in its picture"));
        }
        let order = Order::of(format)?;
        let rows = rows(at.width, at.height, stride, bytes)?;
        let into = self.pixels.chunks_exact_mut(self.width as usize);
        for (into, row) in into.skip(at.y as usize).zip(rows) {
            for (into, four) in into[at.columns()].iter_mut().zip(row.as_chunks().0) {
                *into = order.read(*four);
            }
        }
        Ok(())
    }
}

/// The rows of a picture in `bytes`, each without what comes after its pixels.
fn rows(
    width: u32,
    height: u32,
    stride: u32,
    bytes: &[u8],
) -> io::Result<impl Iterator<Item = &[u8]>> {
    let row = width as usize * 4;
    let (stride, height) = (stride as usize, height as usize);
    // The last may end with its pixels.
    let fits = stride >= row && height > 0 && bytes.len() >= stride * (height - 1) + row;
    fits.then(|| {
        bytes
            .chunks(stride)
            .take(height)
            .map(move |all| &all[..row])
    })
    .ok_or_else(|| wrong("a picture has not all of its pixels"))
}

fn wrong(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// Where a picture is in a window: as large as it can be in its own shape, and in the middle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub at: Rect,
    /// Of the picture.
    size: [u32; 2],
}

impl Place {
    pub fn of([width, height]: [u32; 2], window: [u32; 2]) -> Self {
        let size = [width.max(1), height.max(1)];
        let [across, down] = [0, 1].map(|side| f64::from(window[side]) / f64::from(size[side]));
        let times = across.min(down);
        let [width, height] = [0, 1].map(|side| {
            let side_of = (f64::from(size[side]) * times).round() as u32;
            side_of.clamp(1, window[side].max(1))
        });
        let at = Rect {
            x: window[0].saturating_sub(width) / 2,
            y: window[1].saturating_sub(height) / 2,
            width,
            height,
        };
        Self { at, size }
    }

    /// How many of the window's pixels one of the picture's takes.
    pub fn times(self) -> f64 {
        f64::from(self.at.width) / f64::from(self.size[0])
    }

    /// The pixel of the picture under a place in the window, or the closest one.
    pub fn inside(self, x: f64, y: f64) -> [u32; 2] {
        let one = |at: f64, start: u32, long: u32, size: u32| {
            let at = (at - f64::from(start)) * f64::from(size) / f64::from(long);
            (at.max(0.) as u32).min(size - 1)
        };
        [
            one(x, self.at.x, self.at.width, self.size[0]),
            one(y, self.at.y, self.at.height, self.size[1]),
        ]
    }

    /// The part of the window that a part of the picture is seen in.
    pub fn outside(self, part: Rect) -> Rect {
        if [self.at.width, self.at.height] == self.size {
            let (x, y) = (self.at.x + part.x, self.at.y + part.y);
            return Rect { x, y, ..part };
        }
        // A pixel is mixed from its neighbors, too.
        let one = |start: u32, long: u32, size: u32, shown: u32| {
            let times = f64::from(shown) / f64::from(size);
            let first = (f64::from(start.saturating_sub(1)) * times) as u32;
            let last = (f64::from(start + long + 1) * times).ceil() as u32;
            (first, last.min(shown) - first.min(shown))
        };
        let (x, width) = one(part.x, part.width, self.size[0], self.at.width);
        let (y, height) = one(part.y, part.height, self.size[1], self.at.height);
        Rect {
            x: self.at.x + x,
            y: self.at.y + y,
            width,
            height,
        }
    }
}

/// Between two pixels of a row or a column: the first, the second, and how much of 256 the
/// second is.
#[derive(Clone, Copy)]
struct Between(usize, usize, u32);

fn between(at: Range<usize>, long: u32, size: u32) -> Vec<Between> {
    let times = f64::from(size) / f64::from(long);
    at.map(|at| {
        // From the middle of a pixel to the middle of a pixel.
        let place = ((at as f64 + 0.5) * times - 0.5).clamp(0., f64::from(size - 1));
        let first = place as usize;
        let second = (first + 1).min(size as usize - 1);
        Between(first, second, ((place - first as f64) * 256.) as u32)
    })
    .collect()
}

/// Four numbers of 8 bits at once, two and two.
fn mix(one: u32, other: u32, part: u32) -> u32 {
    const HALF: u32 = 0x00ff_00ff;
    let two = |one: u32, other: u32| ((one * (256 - part) + other * part) >> 8) & HALF;
    two(one & HALF, other & HALF) | two(one >> 8 & HALF, other >> 8 & HALF) << 8
}

/// Draws `picture` into a window that is `width` pixels wide, where it has to be drawn anew.
/// Around the picture it is black. `is_dim`: it stands still.
pub fn draw(
    picture: &Picture,
    place: Place,
    window: &mut [u32],
    width: usize,
    anew: Rect,
    is_dim: bool,
) {
    let height = window.len() / width.max(1);
    let anew = anew.cut(width as u32, height as u32);
    let at = place.at;
    let (left, right) = (at.x as usize, (at.x + at.width) as usize);
    let columns = anew.columns();
    let seen = columns.start.max(left)..columns.end.min(right);
    let is_whole = [at.width, at.height] == [picture.width, picture.height];
    let across = match is_whole || seen.is_empty() {
        true => Vec::new(),
        false => between(
            seen.start - left..seen.end - left,
            at.width,
            picture.width.max(1),
        ),
    };
    for y in anew.rows() {
        let row = &mut window[y * width..][columns.clone()];
        let has_picture = (at.rows().contains(&y)) && !seen.is_empty() && picture.width > 0;
        if !has_picture {
            row.fill(0);
            continue;
        }
        let (before, rest) = row.split_at_mut(seen.start - columns.start);
        let (into, after) = rest.split_at_mut(seen.len());
        before.fill(0);
        after.fill(0);
        let y = y - at.y as usize;
        let from = |row: usize| &picture.pixels[row * picture.width as usize..];
        if is_whole {
            into.copy_from_slice(&from(y)[seen.start - left..][..seen.len()]);
        } else {
            let down = between(y..y + 1, at.height, picture.height)[0];
            let (upper, lower) = (from(down.0), from(down.1));
            for (into, across) in into.iter_mut().zip(&across) {
                let Between(first, second, part) = *across;
                let one = mix(upper[first], upper[second], part);
                let other = mix(lower[first], lower[second], part);
                *into = mix(one, other, down.2);
            }
        }
        if is_dim {
            for pixel in into {
                *pixel = *pixel >> 1 & 0x007f_7f7f;
            }
        }
    }
}

/// A pointer's picture: premultiplied `0xAARRGGBB`, and where it points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pointer {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
    pub hot: [u32; 2],
}

/// The longest side of a pointer.
const POINTER: u32 = 512;

impl Pointer {
    pub fn read([width, height]: [i32; 2], hot: [i32; 2], bytes: &[u8]) -> io::Result<Self> {
        let sides = [width, height].map(|side| u32::try_from(side).unwrap_or(0));
        if sides.iter().any(|side| !(1..=POINTER).contains(side)) {
            return Err(wrong("a pointer is empty or too large"));
        }
        let [width, height] = sides;
        let (pixels, _) = bytes.as_chunks();
        if pixels.len() != (width * height) as usize {
            return Err(wrong("a pointer has not all of its pixels"));
        }
        let hot = [hot[0].clamp(0, 511) as u32, hot[1].clamp(0, 511) as u32];
        Ok(Self {
            width,
            height,
            pixels: pixels
                .iter()
                .map(|four| u32::from_le_bytes(*four))
                .collect(),
            hot: [hot[0].min(width - 1), hot[1].min(height - 1)],
        })
    }

    /// In another size, as red, green, blue and what covers, each by itself.
    pub fn colors(&self, times: f64) -> (u16, u16, [u16; 2], Vec<u8>) {
        let side = |side: u32| ((f64::from(side) * times).round() as u32).clamp(1, POINTER);
        let (width, height) = (side(self.width), side(self.height));
        let row = |row: usize| &self.pixels[row * self.width as usize..];
        let across = between(0..width as usize, width, self.width);
        let down = between(0..height as usize, height, self.height);
        let mut all = Vec::with_capacity((width * height) as usize * 4);
        for y in down {
            let (upper, lower) = (row(y.0), row(y.1));
            for x in &across {
                let one = mix(upper[x.0], upper[x.1], x.2);
                let pixel = mix(one, mix(lower[x.0], lower[x.1], x.2), y.2);
                let cover = pixel >> 24;
                let plain = |at: u32| {
                    let color = pixel >> at & 0xff;
                    (color * 255).checked_div(cover).unwrap_or(0).min(255) as u8
                };
                all.extend([plain(16), plain(8), plain(0), cover as u8]);
            }
        }
        let hot = [(self.hot[0], width), (self.hot[1], height)];
        let hot = hot.map(|(at, side)| ((f64::from(at) * times) as u32).min(side - 1) as u16);
        (width as u16, height as u16, hot, all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XRGB: u32 = 0x2002_0888;

    fn picture(width: u32, height: u32) -> Picture {
        let pixels = (0..width * height).map(|at| (at * 0x01_0305) & 0xff_ffff);
        Picture {
            width,
            height,
            pixels: pixels.collect(),
        }
    }

    #[test]
    fn it_reads_what_qemu_sends() {
        let mut picture = Picture::default();
        // Two rows with a byte too many each time, and the last without.
        let bytes = [
            &[3, 2, 1, 9, 0, 0, 0, 9, 7, 7, 7, 7][..],
            &[6, 5, 4, 9, 0, 0, 1, 9],
        ];
        let bytes = bytes.concat();
        let new = picture.replace([2, 2], 12, XRGB, &bytes).unwrap();
        assert_eq!(new, Some(Rect::all(2, 2)));
        assert_eq!(picture.replace([2, 2], 12, XRGB, &bytes).unwrap(), None);
        assert_eq!(picture.pixels, [0x010203, 0, 0x040506, 0x010000]);
        // The other way around.
        let at = Rect {
            x: 1,
            y: 1,
            width: 1,
            height: 1,
        };
        picture.change(at, 4, 0x2003_0888, &[1, 2, 3, 0]).unwrap();
        assert_eq!(picture.pixels[3], 0x010203);
        let second = Rect {
            y: 1,
            ..Rect::all(2, 1)
        };
        let differs = picture.replace([2, 2], 12, XRGB, &bytes).unwrap();
        assert_eq!(differs, Some(second));

        let before = picture.clone();
        let outside = Rect { x: 2, ..at };
        let wide = Rect {
            width: u32::MAX - 1,
            ..at
        };
        for at in [outside, wide, Rect { width: 0, ..at }] {
            assert!(picture.change(at, 4, XRGB, &[0; 64]).is_err());
        }
        assert!(picture.change(at, 4, XRGB, &[0; 3]).is_err());
        assert!(picture.change(at, 3, XRGB, &[0; 64]).is_err());
        assert!(picture.change(at, 4, 0x1002_0565, &[0; 64]).is_err());
        assert!(picture.replace([SIDE + 1, 1], 4, XRGB, &[0; 9]).is_err());
        assert!(picture.replace([2, 0], 8, XRGB, &[0; 9]).is_err());
        assert_eq!(picture, before);
    }

    #[test]
    fn it_is_in_the_middle_and_known_from_there() {
        let place = Place::of([100, 50], [400, 300]);
        let at = Rect {
            y: 50,
            ..Rect::all(400, 200)
        };
        assert_eq!(place.at, at);
        assert_eq!(place.times(), 4.);
        assert_eq!(place.inside(0., 0.), [0, 0]);
        assert_eq!(place.inside(203., 153.), [50, 25]);
        assert_eq!(place.inside(9999., 9999.), [99, 49]);
        // Nothing to divide by.
        assert_eq!(Place::of([0, 0], [0, 0]).inside(1., 1.), [0, 0]);
    }

    /// Whether what is drawn part by part is what is drawn at once.
    #[test]
    fn a_part_is_drawn_as_the_whole_is() {
        let window = [37, 29];
        for size in [[37, 29], [20, 16], [74, 60], [13, 40]] {
            let new = picture(size[0], size[1]);
            let mut old = new.clone();
            let part = Rect {
                x: 3,
                y: 5,
                width: 7,
                height: 4,
            };
            for y in part.rows() {
                for x in part.columns() {
                    old.pixels[y * size[0] as usize + x] ^= 0xff_ffff;
                }
            }
            let place = Place::of(size, window);
            let all = Rect::all(window[0], window[1]);
            let mut whole = vec![1; 37 * 29];
            draw(&new, place, &mut whole, 37, all, false);
            let mut parts = vec![1; 37 * 29];
            draw(&old, place, &mut parts, 37, all, false);
            assert!(parts != whole);
            draw(&new, place, &mut parts, 37, place.outside(part), false);
            assert!(parts == whole, "{size:?}");
            if size == window {
                assert_eq!(whole, new.pixels);
            }
        }
        // One color stays that color, and is half of it where it stands still.
        let plain = Picture {
            pixels: vec![0x80_4020; 6],
            width: 3,
            height: 2,
        };
        let mut window = vec![1; 90 * 80];
        let place = Place::of([3, 2], [90, 80]);
        draw(&plain, place, &mut window, 90, Rect::all(90, 80), true);
        assert_eq!(window[0], 0);
        assert!(window[90 * 10..90 * 70].iter().all(|one| *one == 0x40_2010));
    }

    #[test]
    fn a_pointer_in_other_sizes() {
        let half = 0x80_80_00_00_u32.to_le_bytes();
        let pointer = Pointer::read([2, 2], [1, 9], &half.repeat(4)).unwrap();
        assert_eq!(pointer.hot, [1, 1]);
        let (width, height, hot, colors) = pointer.colors(2.);
        assert_eq!((width, height, hot), (4, 4, [2, 2]));
        assert_eq!(colors[..4], [255, 0, 0, 128]);
        assert_eq!(pointer.colors(0.1).0, 1);
        assert!(Pointer::read([2, 3], [0, 0], &[0; 16]).is_err());
        assert!(Pointer::read([-1, 1], [0, 0], &[]).is_err());
    }
}
