use std::io;

use hidecore_desktop::Part;
use hidecore_desktop::picture::{check, put};
use hidecore_platform::macos::desktop::{Shown, Surface};

/// So many places for pictures has a window at the most: the one on the screen, those that wait to be
/// there, and the one that is drawn. A screen that keeps more is not waited for.
const PLACES: usize = 5;

/// Rectangles that are copied one by one. With more, all of it is.
const RECTANGLES: usize = 256;

/// A window's pictures. The screen reads one while the next is drawn, so there are several, and each
/// remembers in what it differs from the last.
#[derive(Debug, Default)]
pub struct Frames {
    size: (u32, u32),
    all: Vec<Frame>,
    /// The last whole one.
    last: Option<usize>,
    /// The one that has begun.
    drawn: Option<usize>,
}

#[derive(Debug)]
struct Frame {
    surface: Surface,
    /// What was drawn since in others and not here, each a place and a size.
    behind: Vec<[u32; 4]>,
}

impl Frames {
    /// It is as the last one then, or empty if its size is another.
    pub fn begin(&mut self, width: u32, height: u32) -> io::Result<()> {
        if self.size != (width, height) || self.last.is_none() {
            check(width, height)?;
            self.size = (width, height);
            self.last = None;
            self.all = vec![self.empty()?];
            self.drawn = Some(0);
            return Ok(());
        }
        let last = self.last.expect("seen above");
        let is_free = |(at, frame): &(usize, &Frame)| *at != last && !frame.surface.is_in_use();
        let free = self.all.iter().enumerate().find(is_free);
        let at = match free {
            Some((at, _)) => at,
            None if self.all.len() < PLACES => {
                self.all.push(self.empty()?);
                self.all.len() - 1
            }
            None => {
                // Whoever still shows the one that was here keeps it.
                let at = usize::from(last == 0);
                self.all[at] = self.empty()?;
                at
            }
        };
        let [to, from] = self
            .all
            .get_disjoint_mut([at, last])
            .expect("they are two, and there");
        to.surface.copy(&from.surface, &to.behind)?;
        to.behind.clear();
        self.drawn = Some(at);
        Ok(())
    }

    /// Nothing is in it, so it is behind with all.
    fn empty(&self) -> io::Result<Frame> {
        let (width, height) = self.size;
        Ok(Frame {
            surface: Surface::new(width, height)?,
            behind: vec![[0, 0, width, height]],
        })
    }

    pub fn put(&mut self, parts: &[Part], bytes: &[u8]) -> io::Result<()> {
        let drawn = self.drawn.ok_or_else(not_begun)?;
        self.all[drawn]
            .surface
            .draw(|pixels| put(parts, bytes, pixels))??;
        let (width, height) = self.size;
        for (at, frame) in self.all.iter_mut().enumerate() {
            if at == drawn {
                continue;
            }
            let new = parts
                .iter()
                .map(|one| [one.x, one.y, one.width, one.height]);
            frame.behind.extend(new);
            if frame.behind.len() > RECTANGLES {
                frame.behind = vec![[0, 0, width, height]];
            }
        }
        Ok(())
    }

    /// It with its size, to be shown.
    pub fn complete(&mut self) -> io::Result<(Shown, (u32, u32))> {
        let drawn = self.drawn.take().ok_or_else(not_begun)?;
        self.last = Some(drawn);
        Ok((self.all[drawn].surface.shown(), self.size))
    }
}

fn not_begun() -> io::Error {
    let what = "there are pieces of a picture that did not begin";
    io::Error::new(io::ErrorKind::InvalidData, what)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use hidecore_desktop::picture::{Canvas, PIXEL, pack};

    use super::*;

    impl Frames {
        fn pixels(&mut self) -> Vec<u8> {
            let row = self.size.0 as usize * PIXEL;
            let last = self.last.unwrap();
            let surface = &mut self.all[last].surface;
            let rows = surface.draw(|pixels| {
                let rows = pixels.bytes.chunks(pixels.stride);
                rows.flat_map(|all| all[..row].to_vec()).collect()
            });
            rows.unwrap()
        }
    }

    /// However long the screen holds on to them.
    #[test]
    fn each_picture_is_the_last_one_and_what_changed() {
        for held in 0..8 {
            let (mut frames, mut canvas) = (Frames::default(), Canvas::default());
            let mut on_the_screen = VecDeque::new();
            let mut any = 7_u32;
            let mut below = |most: u32| {
                any = any.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (any >> 8) % most
            };
            for number in 0..60 {
                let (width, height) = if number < 30 { (90, 61) } else { (61, 90) };
                frames.begin(width, height).unwrap();
                canvas.begin(width, height).unwrap();
                for _ in 0..below(4) {
                    let (x, y) = (below(width), below(height));
                    let (wide, high) = (1 + below(width - x), 1 + below(height - y));
                    let color = below(256) as u8;
                    let pixels = vec![color; (wide * high) as usize * PIXEL];
                    let mut bytes = Vec::new();
                    let all = [0, 0, wide, high];
                    let part = pack(&pixels, wide as usize * PIXEL, all, &mut bytes);
                    let part = Part { x, y, ..part };
                    frames.put(&[part], &bytes).unwrap();
                    canvas.put(&[part], &bytes).unwrap();
                }
                let (shown, size) = frames.complete().unwrap();
                assert_eq!(size, (width, height));
                assert!(frames.pixels() == canvas.pixels(), "{number} with {held}");
                on_the_screen.push_back(shown);
                if on_the_screen.len() > held {
                    on_the_screen.pop_front();
                }
                assert!(frames.all.len() <= PLACES);
            }
        }
    }

    #[test]
    fn a_picture_that_did_not_begin_is_refused() {
        let mut frames = Frames::default();
        assert!(frames.put(&[], &[]).is_err());
        assert!(frames.complete().is_err());
        assert!(frames.begin(0, 4).is_err());
        assert!(frames.begin(1 << 14, 1 << 14).is_err());
    }
}
