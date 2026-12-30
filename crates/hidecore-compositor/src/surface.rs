//! What programs drew, surface by surface.

use std::sync::{Mutex, MutexGuard};

use hidecore_desktop::picture::PIXEL;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_callback::WlCallback;
use smithay::reexports::wayland_server::protocol::wl_shm;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::Rectangle;
use smithay::wayland::compositor::{
    BufferAssignment, Damage, RectangleKind, SubsurfaceCachedState, SurfaceAttributes, SurfaceData,
    TraversalAction, with_surface_tree_downward, with_surface_tree_upward,
};
use smithay::wayland::viewporter::{ViewportCachedState, ensure_viewport_valid};

use crate::limits::{Room, Share, Taken};
use crate::rect::Rect;
use crate::shm::Shared;

/// The most pixels for a point that the screen's side takes.
const SCALE: i32 = 8;

/// The last picture of a surface: ours, for the program goes on with its own as soon as it was read.
#[derive(Debug, Default)]
pub struct Drawn {
    pub width: i32,
    pub height: i32,
    /// Pixels for each point.
    scale: i32,
    /// What the program wants instead of all of it at that scale.
    view: View,
    pub opaque: bool,
    /// Without room between the rows.
    pub pixels: Vec<u8>,
    share: Option<[Share; 2]>,
}

/// Which part of a picture is seen, and how large.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct View {
    /// In points of the picture.
    part: Option<[f64; 4]>,
    /// In points.
    size: Option<(i32, i32)>,
}

impl Drawn {
    /// In points.
    pub fn covers(&self) -> Rect {
        match self.view.size {
            Some((width, height)) if !self.pixels.is_empty() => Rect::new(0, 0, width, height),
            _ => {
                let part = self.part();
                Rect::new(0, 0, part.width, part.height).scaled(1, self.scale.max(1))
            }
        }
    }

    /// How many pixels it has for each point. It may be about that many, if the program chose a size.
    pub fn scale(&self) -> i32 {
        match self.view.size {
            Some((width, _)) => {
                let (pixels, width) = (i64::from(self.part().width), i64::from(width.max(1)));
                let scale = ((pixels + width / 2) / width).clamp(1, SCALE.into());
                i32::try_from(scale).expect("just clamped")
            }
            None => self.scale.max(1),
        }
    }

    /// What of it is seen, in its pixels: whole ones.
    fn part(&self) -> Rect {
        let whole = Rect::new(0, 0, self.width, self.height);
        let Some([x, y, width, height]) = self.view.part else {
            return whole;
        };
        let scale = f64::from(self.scale.max(1));
        #[allow(clippy::cast_possible_truncation, reason = "it is in the picture")]
        let [left, top, right, bottom] = [
            (x * scale).floor() as i32,
            (y * scale).floor() as i32,
            ((x + width) * scale).ceil() as i32,
            ((y + height) * scale).ceil() as i32,
        ];
        Rect::new(left, top, right - left, bottom - top).and(whole)
    }

    /// How many of its pixels, across and down, there are for how many of the window's, if it is
    /// at `at` there. `None`: one for one.
    fn stretch(&self, at: Rect, scale: i32) -> Option<[(i32, i32); 2]> {
        if self.view.size.is_none() {
            return (self.scale != scale).then_some([(self.scale.max(1), scale); 2]);
        }
        let part = self.part();
        // One whose size is no whole number of points is a little smaller.
        let is_same = |at: i32, part: i32| (0..scale).contains(&at.saturating_sub(part));
        let same = is_same(at.width, part.width) && is_same(at.height, part.height);
        (!same).then_some([(part.width, at.width), (part.height, at.height)])
    }

    /// Where `rect`, in its pixels, is in a window that has all of it at `at`.
    pub fn seen_at(&self, rect: Rect, at: Rect, scale: i32) -> Rect {
        let part = self.part();
        let rect = rect.and(part);
        if rect.is_empty() {
            return Rect::default();
        }
        let rect = rect.moved(-part.x, -part.y);
        let rect = match self.stretch(at, scale) {
            None => rect,
            Some([(own, across), (own_down, down)]) => {
                let (x, y) = (rect.scaled(across, own), rect.scaled(down, own_down));
                Rect::new(x.x, y.y, x.width, y.height)
            }
        };
        rect.moved(at.x, at.y)
    }
}

/// Where a surface is in its window.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub surface: WlSurface,
    /// In pixels of the window.
    pub at: Rect,
}

/// What came with a commit.
#[derive(Default)]
pub struct News {
    /// What is new of each surface, in its own pixels.
    pub drawn: Vec<(WlSurface, Rect)>,
    pub callbacks: Vec<WlCallback>,
}

pub fn drawn(data: &SurfaceData) -> MutexGuard<'_, Drawn> {
    data.data_map
        .insert_if_missing_threadsafe(|| Mutex::new(Drawn::default()));
    let drawn = data.data_map.get::<Mutex<Drawn>>().expect("just made");
    drawn.lock().expect("never poisoned")
}

/// Reads what the surface and those on it have that is new.
/// `None`: the program has no room for it, and was thrown out.
pub fn read(surface: &WlSurface, taken: &Taken, room: &Room) -> Option<News> {
    let mut news = News::default();
    let mut fits = true;
    with_surface_tree_upward(
        surface,
        (),
        |_, _, ()| TraversalAction::DoChildren(()),
        |surface, data, ()| {
            let share = |bytes| taken.picture(bytes, room);
            fits = fits && read_one(surface, data, &mut news, share);
        },
        |_, _, ()| true,
    );
    fits.then_some(news)
}

/// `false`: there is no room for the picture.
fn read_one(
    surface: &WlSurface,
    data: &SurfaceData,
    news: &mut News,
    share: impl FnOnce(usize) -> Option<[Share; 2]>,
) -> bool {
    let mut state = data.cached_state.get::<SurfaceAttributes>();
    let state = state.current();
    news.callbacks.append(&mut state.frame_callbacks);
    let damage = std::mem::take(&mut state.damage);
    let mut drawn = drawn(data);
    let scale = state.buffer_scale.clamp(1, SCALE);
    let mut all = std::mem::replace(&mut drawn.scale, scale) != scale;
    let view = {
        let mut view = data.cached_state.get::<ViewportCachedState>();
        let view = view.current();
        let part = |part: Rectangle<f64, _>| [part.loc.x, part.loc.y, part.size.w, part.size.h];
        View {
            part: view.src.map(part),
            size: view.dst.map(Into::into),
        }
    };
    all |= std::mem::replace(&mut drawn.view, view) != view;
    match state.buffer.take() {
        None => {}
        Some(BufferAssignment::Removed) => {
            *drawn = Drawn {
                view,
                ..Drawn::default()
            };
            all = true;
        }
        Some(BufferAssignment::NewBuffer(buffer)) => {
            let Some(shared) = buffer.data::<Shared>() else {
                return true;
            };
            let [width, height] = [shared.width, shared.height]
                .map(|side| i32::try_from(side).expect("a picture's side is short"));
            let whole = Rect::new(0, 0, width, height);
            let before = (drawn.width, drawn.height, drawn.opaque);
            if before != (width, height, shared.opaque) {
                all = true;
                let size = shared.width as usize * shared.height as usize * PIXEL;
                // Gives back what it had first.
                *drawn = Drawn {
                    scale,
                    view,
                    ..Drawn::default()
                };
                drawn.share = share(size);
                if drawn.share.is_none() {
                    return false;
                }
                (drawn.width, drawn.height, drawn.opaque) = (width, height, shared.opaque);
                drawn.pixels = vec![0; size];
            }
            let rects = if all {
                vec![whole]
            } else {
                let rects = damage.into_iter().map(|damage| match damage {
                    Damage::Buffer(rect) => rect_of(rect.loc.into(), rect.size.into()),
                    Damage::Surface(_) if view != View::default() => whole,
                    Damage::Surface(rect) => {
                        rect_of(rect.loc.into(), rect.size.into()).scaled(scale, 1)
                    }
                });
                merged(rects.map(|rect| rect.and(whole)))
            };
            for rect in rects {
                if !shared.read(rect, &mut drawn.pixels) {
                    let error = "the picture's memory is shorter than was said";
                    buffer.post_error(wl_shm::Error::InvalidFd, error);
                    return true;
                }
                news.drawn.push((surface.clone(), rect));
            }
            buffer.release();
        }
    }
    if !drawn.pixels.is_empty() {
        let points = Rect::new(0, 0, drawn.width, drawn.height).scaled(1, scale);
        // It says what is wrong itself.
        if !ensure_viewport_valid(data, (points.width, points.height).into()) {
            return true;
        }
    }
    if all {
        let whole = Rect::new(0, 0, drawn.width, drawn.height);
        news.drawn.push((surface.clone(), whole));
    }
    true
}

pub fn rect_of((x, y): (i32, i32), (width, height): (i32, i32)) -> Rect {
    Rect::new(x, y, width, height)
}

/// The rectangles that are not empty: one around all of them, if there are many.
fn merged(rects: impl Iterator<Item = Rect>) -> Vec<Rect> {
    const MANY: usize = 32;
    let rects: Vec<Rect> = rects.filter(|rect| !rect.is_empty()).collect();
    if rects.len() <= MANY {
        return rects;
    }
    rects.into_iter().reduce(Rect::around).into_iter().collect()
}

/// Where a surface on another one is, from what the one below it has.
fn place(data: &SurfaceData, below: (i32, i32)) -> (i32, i32) {
    if data.role != Some("subsurface") {
        return below;
    }
    let at = data
        .cached_state
        .get::<SubsurfaceCachedState>()
        .current()
        .location;
    (below.0.saturating_add(at.x), below.1.saturating_add(at.y))
}

/// The surfaces of a window from the lowest to the highest. `origin` is where the first one is, in
/// points, and `scale` the pixels of the window for each point.
pub fn pieces(surface: &WlSurface, origin: (i32, i32), scale: i32) -> Vec<Piece> {
    let mut pieces = Vec::new();
    with_surface_tree_upward(
        surface,
        origin,
        |_, data, below| {
            // What is on one that shows nothing is not shown either.
            if drawn(data).pixels.is_empty() {
                TraversalAction::SkipChildren
            } else {
                TraversalAction::DoChildren(place(data, *below))
            }
        },
        |surface, data, below| {
            let drawn = drawn(data);
            if !drawn.pixels.is_empty() {
                let (x, y) = place(data, *below);
                let at = drawn.covers().moved(x, y).scaled(scale, 1);
                let surface = surface.clone();
                pieces.push(Piece { surface, at });
            }
        },
        |_, _, _| true,
    );
    pieces
}

/// The surface that is hit at a point of the window, and where that surface begins.
pub fn hit(
    surface: &WlSurface,
    origin: (i32, i32),
    (x, y): (f64, f64),
) -> Option<(WlSurface, (i32, i32))> {
    let found = std::cell::RefCell::new(None);
    with_surface_tree_downward(
        surface,
        origin,
        |_, data, below| {
            if drawn(data).pixels.is_empty() {
                TraversalAction::SkipChildren
            } else {
                TraversalAction::DoChildren(place(data, *below))
            }
        },
        |surface, data, below| {
            let mut found = found.borrow_mut();
            if found.is_some() {
                return;
            }
            let (left, top) = place(data, *below);
            #[allow(
                clippy::cast_possible_truncation,
                reason = "a window's sides are short"
            )]
            let inside = (
                (x.floor() as i32).saturating_sub(left),
                (y.floor() as i32).saturating_sub(top),
            );
            let covers = drawn(data).covers();
            let is_in = covers.meets(Rect::new(inside.0, inside.1, 1, 1));
            let mut state = data.cached_state.get::<SurfaceAttributes>();
            let takes = state.current().input_region.as_ref();
            if is_in && takes.is_none_or(|region| region.contains(inside)) {
                *found = Some((surface.clone(), (left, top)));
            }
        },
        |_, _, _| found.borrow().is_none(),
    );
    found.into_inner()
}

/// Whether the program says that nothing of `rect`, in points of the surface, is see-through.
pub fn is_opaque(data: &SurfaceData, rect: Rect) -> bool {
    if drawn(data).opaque {
        return true;
    }
    let mut state = data.cached_state.get::<SurfaceAttributes>();
    let Some(region) = &state.current().opaque_region else {
        return false;
    };
    let mut rects = region.rects.iter();
    let all_add = rects.all(|(kind, _)| matches!(kind, RectangleKind::Add));
    all_add
        && region.rects.iter().any(|(_, one)| {
            let one = rect_of(one.loc.into(), one.size.into());
            one.and(rect) == rect
        })
}

/// Draws the part of `drawn` that is in `tile` over what is in `into`, the tile's pixels. `at` is
/// where all of `drawn` is; both are in pixels of the window.
pub fn draw(drawn: &Drawn, at: Rect, scale: i32, tile: Rect, into: &mut [u8]) {
    let seen = at.and(tile);
    if seen.is_empty() {
        return;
    }
    let long = |length: i32| usize::try_from(length).expect("it is inside");
    let (row, own) = (long(tile.width) * PIXEL, long(drawn.width) * PIXEL);
    let part = drawn.part();
    let stretch = drawn.stretch(at, scale);
    let [across, down] = stretch.unwrap_or([(1, 1); 2]);
    // Another scale than the window's: the nearest pixel.
    let from = |at: i32, (own, window): (i32, i32), most: i32| {
        let at = i64::from(at) * i64::from(own) / i64::from(window);
        usize::try_from(at.min(i64::from(most) - 1)).expect("it is inside")
    };
    if part.is_empty() {
        return;
    }
    for y in seen.y..seen.bottom() {
        let to = long(y - tile.y) * row + long(seen.x - tile.x) * PIXEL;
        let to = &mut into[to..][..long(seen.width) * PIXEL];
        let line = long(part.y) + from(y - at.y, down, part.height);
        let line = &drawn.pixels[line * own..][..own];
        let line = &line[long(part.x) * PIXEL..][..long(part.width) * PIXEL];
        if stretch.is_none() {
            let left = long(seen.x - at.x) * PIXEL;
            // One whose size is no whole number of points ends early.
            let left = left.min(line.len());
            let there = (line.len() - left).min(to.len());
            cover(&line[left..][..there], &mut to[..there], drawn.opaque);
        } else {
            for (x, to) in (seen.x..).zip(to.as_chunks_mut::<PIXEL>().0) {
                let x = from(x - at.x, across, part.width) * PIXEL;
                cover(&line[x..][..PIXEL], to, drawn.opaque);
            }
        }
    }
}

fn cover(from: &[u8], to: &mut [u8], opaque: bool) {
    if opaque {
        to.copy_from_slice(from);
        return;
    }
    for (from, to) in from
        .as_chunks::<PIXEL>()
        .0
        .iter()
        .zip(to.as_chunks_mut::<PIXEL>().0)
    {
        match from[3] {
            255 => to.copy_from_slice(from),
            covers => {
                for (from, to) in from.iter().zip(to) {
                    let left = u16::from(*to) * u16::from(255 - covers);
                    let left = u8::try_from((left + 127) / 255).expect("a share of a byte");
                    *to = from.saturating_add(left);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(width: i32, height: i32, scale: i32, pixel: [u8; 4]) -> Drawn {
        let count = usize::try_from(width * height).unwrap();
        Drawn {
            width,
            height,
            scale,
            opaque: pixel[3] == 255,
            pixels: pixel.repeat(count),
            view: View::default(),
            share: None,
        }
    }

    #[test]
    fn surfaces_cover_each_other() {
        let tile = Rect::new(64, 0, 4, 2);
        let mut into = vec![0; 32];
        draw(
            &plain(100, 10, 1, [10, 20, 30, 255]),
            Rect::new(0, 0, 100, 10),
            1,
            tile,
            &mut into,
        );
        assert_eq!(into, [10, 20, 30, 255].repeat(8));
        // Half of it shines through, at one pixel.
        let half = plain(1, 1, 1, [50, 0, 0, 128]);
        draw(&half, Rect::new(65, 1, 1, 1), 1, tile, &mut into);
        assert_eq!(into[20..24], [55, 10, 15, 255]);
        assert_eq!(
            into.chunks(4)
                .filter(|pixel| **pixel == [10, 20, 30, 255])
                .count(),
            7
        );
        // One pixel of a program that knows no Retina is four, and what is outside is left alone.
        let mut into = vec![0; 32];
        draw(
            &plain(1, 1, 1, [1, 2, 3, 255]),
            Rect::new(66, -1, 2, 2),
            2,
            tile,
            &mut into,
        );
        assert_eq!(into[8..16], [1, 2, 3, 255, 1, 2, 3, 255]);
        assert!(into[16..].iter().all(|byte| *byte == 0));
    }
}
