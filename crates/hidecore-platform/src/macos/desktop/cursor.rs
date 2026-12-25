//! How the pointer looks over a window.

use hidecore_desktop::picture::PIXEL;
use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::{AllocAnyThread, msg_send, sel};
use objc2_app_kit::{NSBitmapImageRep, NSCursor, NSDeviceRGBColorSpace, NSImage};
use objc2_foundation::{NSPoint, NSSize};

/// One for a window, as its program wants it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cursor {
    /// By the names of CSS.
    Named(String),
    /// Its pixels are as in a window's picture.
    Picture {
        pixels: Vec<u8>,
        width: u32,
        height: u32,
        scale: u32,
        /// The pixel that points.
        at: (u32, u32),
    },
    Hidden,
}

impl Cursor {
    pub(super) fn made(&self) -> Retained<NSCursor> {
        match self {
            Self::Named(name) => named(name),
            Self::Picture {
                pixels,
                width,
                height,
                scale,
                at,
            } => {
                drawn(pixels, (*width, *height), *scale, *at).unwrap_or_else(NSCursor::arrowCursor)
            }
            Self::Hidden => {
                drawn(&[0; PIXEL], (1, 1), 1, (0, 0)).unwrap_or_else(NSCursor::arrowCursor)
            }
        }
    }
}

#[expect(deprecated, reason = "what takes their place needs macOS 15")]
fn named(name: &str) -> Retained<NSCursor> {
    match name {
        "text" => NSCursor::IBeamCursor(),
        "vertical-text" => NSCursor::IBeamCursorForVerticalLayout(),
        "pointer" => NSCursor::pointingHandCursor(),
        "grab" => NSCursor::openHandCursor(),
        "grabbing" | "move" | "all-scroll" => NSCursor::closedHandCursor(),
        "crosshair" | "cell" => NSCursor::crosshairCursor(),
        "not-allowed" | "no-drop" => NSCursor::operationNotAllowedCursor(),
        "copy" => NSCursor::dragCopyCursor(),
        "alias" => NSCursor::dragLinkCursor(),
        "context-menu" => NSCursor::contextualMenuCursor(),
        "n-resize" => NSCursor::resizeUpCursor(),
        "s-resize" => NSCursor::resizeDownCursor(),
        "e-resize" => NSCursor::resizeRightCursor(),
        "w-resize" => NSCursor::resizeLeftCursor(),
        "ew-resize" | "col-resize" => NSCursor::resizeLeftRightCursor(),
        "ns-resize" | "row-resize" => NSCursor::resizeUpDownCursor(),
        "nw-resize" | "se-resize" | "nwse-resize" => corner(false),
        "ne-resize" | "sw-resize" | "nesw-resize" => corner(true),
        _ => NSCursor::arrowCursor(),
    }
}

/// Before macOS 15 there is none for a corner that a program may use.
fn corner(rises: bool) -> Retained<NSCursor> {
    // `NSCursorFrameResizePosition` and `NSCursorFrameResizeDirectionsAll`.
    const TOP_LEFT: usize = 1 | 1 << 1;
    const TOP_RIGHT: usize = 1 | 1 << 3;
    const BOTH_WAYS: usize = 3;
    let class = AnyClass::get(c"NSCursor").expect("AppKit has it");
    let selector = sel!(frameResizeCursorFromPosition:inDirections:);
    if class.class_method(selector).is_none() {
        return NSCursor::arrowCursor();
    }
    let position = if rises { TOP_RIGHT } else { TOP_LEFT };
    // SAFETY: it is there, and takes two plain numbers.
    unsafe { msg_send![class, frameResizeCursorFromPosition: position, inDirections: BOTH_WAYS] }
}

/// `None`: the numbers do not fit each other, or there is no room.
fn drawn(
    pixels: &[u8],
    (width, height): (u32, u32),
    scale: u32,
    at: (u32, u32),
) -> Option<Retained<NSCursor>> {
    let row = width as usize * PIXEL;
    if pixels.is_empty() || pixels.len() != row * height as usize {
        return None;
    }
    // SAFETY: it makes room of its own, as many bytes as asked for here.
    let picture = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            width as isize,
            height as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            row as isize,
            32,
        )
    }?;
    let room = std::ptr::NonNull::new(picture.bitmapData())?;
    // SAFETY: rows of the length that was asked for, and nobody else has them yet.
    let room = unsafe { std::slice::from_raw_parts_mut(room.as_ptr(), pixels.len()) };
    let all = room.as_chunks_mut::<PIXEL>().0.iter_mut();
    for (to, [blue, green, red, covers]) in all.zip(pixels.as_chunks::<PIXEL>().0) {
        *to = [*red, *green, *blue, *covers];
    }
    let points = |pixels: u32| f64::from(pixels) / f64::from(scale.max(1));
    let size = NSSize::new(points(width), points(height));
    picture.setSize(size);
    let image = NSImage::initWithSize(NSImage::alloc(), size);
    image.addRepresentation(&picture);
    let at = NSPoint::new(points(at.0), points(at.1));
    Some(NSCursor::initWithImage_hotSpot(
        NSCursor::alloc(),
        &image,
        at,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_of_the_programs_is_drawn_if_it_is_whole() {
        let pixels = [10, 20, 30, 255].repeat(6);
        let cursor = drawn(&pixels, (3, 2), 2, (1, 1)).unwrap();
        assert_eq!(cursor.hotSpot(), NSPoint::new(0.5, 0.5));
        assert_eq!(cursor.image().size(), NSSize::new(1.5, 1.));
        assert!(drawn(&pixels, (3, 3), 1, (0, 0)).is_none());
        assert!(drawn(&[], (0, 0), 1, (0, 0)).is_none());
    }
}
