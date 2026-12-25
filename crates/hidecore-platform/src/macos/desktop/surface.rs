use std::io;
use std::sync::Arc;

use hidecore_desktop::picture::{PIXEL, Pixels};
use objc2::AllocAnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use objc2_io_surface::{
    IOSurface, IOSurfaceLockOptions, IOSurfacePropertyKeyBytesPerElement,
    IOSurfacePropertyKeyHeight, IOSurfacePropertyKeyPixelFormat, IOSurfacePropertyKeyWidth,
};

/// `BGRA`, as macOS writes four letters in a number.
const FORMAT: u32 = u32::from_be_bytes(*b"BGRA");

/// Pixels that the screen shows without a copy of them. They can be drawn on any thread.
#[derive(Debug)]
pub struct Surface {
    surface: Arc<Retained<IOSurface>>,
    width: u32,
    height: u32,
}

/// One that is to be shown. It keeps the pixels, and cannot draw them.
#[derive(Clone, Debug)]
pub struct Shown(pub(super) Arc<Retained<IOSurface>>);

impl Surface {
    /// An empty one: nothing in it covers anything.
    pub fn new(width: u32, height: u32) -> io::Result<Self> {
        let number = |number: u32| Retained::<AnyObject>::from(NSNumber::new_u32(number));
        // SAFETY: names that the framework has for as long as the process lives.
        let names = unsafe {
            [
                IOSurfacePropertyKeyWidth,
                IOSurfacePropertyKeyHeight,
                IOSurfacePropertyKeyBytesPerElement,
                IOSurfacePropertyKeyPixelFormat,
            ]
        };
        let numbers = [width, height, PIXEL as u32, FORMAT].map(number);
        let about: Retained<NSDictionary<NSString, AnyObject>> =
            NSDictionary::from_retained_objects(&names, &numbers);
        let surface = IOSurface::initWithProperties(IOSurface::alloc(), &about);
        let surface = surface.ok_or_else(|| io::Error::other("there is no room for a picture"))?;
        Ok(Self {
            surface: Arc::new(surface),
            width,
            height,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Whether the screen shows it, or is about to: then it is not to be drawn in.
    pub fn is_in_use(&self) -> bool {
        Arc::strong_count(&self.surface) > 1 || self.surface.isInUse()
    }

    pub fn shown(&self) -> Shown {
        Shown(self.surface.clone())
    }

    pub fn draw<T>(&mut self, draw: impl FnOnce(&mut Pixels) -> T) -> io::Result<T> {
        self.locked(IOSurfaceLockOptions::empty(), |pixels| draw(pixels))
    }

    /// Takes rectangles, each its place and size, from one of the same size.
    ///
    /// # Panics
    ///
    /// If its size is another, or a rectangle is not in it.
    pub fn copy(&mut self, from: &Self, rectangles: &[[u32; 4]]) -> io::Result<()> {
        assert_eq!(self.size(), from.size());
        from.locked(IOSurfaceLockOptions::ReadOnly, |from| {
            self.draw(|to| {
                for [x, y, width, height] in rectangles.iter().map(|one| one.map(|n| n as usize)) {
                    for row in y..y + height {
                        let of = |stride: usize| row * stride + x * PIXEL;
                        let (to_start, from_start) = (of(to.stride), of(from.stride));
                        to.bytes[to_start..][..width * PIXEL]
                            .copy_from_slice(&from.bytes[from_start..][..width * PIXEL]);
                    }
                }
            })
        })?
    }

    fn locked<T>(
        &self,
        how: IOSurfaceLockOptions,
        with: impl FnOnce(&mut Pixels) -> T,
    ) -> io::Result<T> {
        let surface = &self.surface;
        let failed = |what| io::Error::other(format!("a picture cannot be {what}"));
        if surface.lockWithOptions_seed(how, std::ptr::null_mut()) != 0 {
            return Err(failed("drawn"));
        }
        let stride = surface.bytesPerRow() as usize;
        let length = stride * self.height as usize;
        // SAFETY: until it is unlocked its rows are there, as many as it is high. Who draws has
        // it alone, by `&mut`. Who only reads gets it from `copy`, which does not write there.
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(surface.baseAddress().cast::<u8>().as_ptr(), length)
        };
        let done = with(&mut Pixels {
            bytes,
            width: self.width,
            height: self.height,
            stride,
        });
        if surface.unlockWithOptions_seed(how, std::ptr::null_mut()) != 0 {
            return Err(failed("finished"));
        }
        Ok(done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_drawn_is_there_and_can_be_copied() {
        let mut one = Surface::new(33, 7).unwrap();
        let mut other = Surface::new(33, 7).unwrap();
        one.draw(|pixels| {
            assert!(pixels.stride >= 33 * PIXEL && pixels.bytes.iter().all(|byte| *byte == 0));
            pixels.bytes.fill(9);
        })
        .unwrap();
        other.copy(&one, &[[1, 2, 3, 4], [32, 6, 1, 1]]).unwrap();
        let stride = other.draw(|pixels| pixels.stride).unwrap();
        let copied = other.draw(|pixels| pixels.bytes.iter().filter(|byte| **byte == 9).count());
        assert_eq!(copied.unwrap(), (3 * 4 + 1) * PIXEL);
        let first = other.draw(|pixels| pixels.bytes[2 * stride + PIXEL]);
        assert_eq!(first.unwrap(), 9);
    }

    #[test]
    fn one_that_is_to_be_shown_is_in_use() {
        let one = Surface::new(8, 8).unwrap();
        assert!(!one.is_in_use());
        let shown = one.shown();
        assert!(one.is_in_use());
        drop(shown);
        assert!(!one.is_in_use());
    }
}
