//! One window: what its program says of it, and the picture that the screen has.

use std::collections::VecDeque;
use std::time::Instant;

use hidecore_desktop::picture::{self, PIXEL};
use hidecore_desktop::wire::{self, BYTES};
use hidecore_desktop::{
    Cursor, FromGuest, ON_THE_WAY, PIXELS, Place, Room, SIDE, Window as Facts, Wish,
};
use smithay::reexports::wayland_server::protocol::wl_callback::WlCallback;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::Serial;
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::{PopupSurface, ToplevelSurface};

use crate::limits::Share;
use crate::rect::Rect;
use crate::surface::{self, Piece};

/// Pixels on each side of what is compared as one.
const TILE: i32 = 64;

/// Wishes that wait for the stream: a program that has more has them forgotten.
const WISHES: usize = 8;

/// The most rectangles of a message: their list is not to be too long either.
const PARTS: usize = 1024;

/// The most bytes of pixels that are packed for one message: that takes time, and others wait.
const LOOK: usize = 4 << 20;

/// How the window's surfaces lie.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    /// In pixels.
    pub width: i32,
    pub height: i32,
    /// Pixels for each point.
    pub scale: i32,
    /// Where the lowest surface begins, in points from the window's top left. Shadows that a program
    /// draws around itself are outside.
    pub origin: (i32, i32),
    pub pieces: Vec<Piece>,
    pub opaque: bool,
    /// Only of a menu.
    pub place: Option<Place>,
}

/// What all of a picture has besides its pixels.
#[derive(Clone, Copy, PartialEq)]
struct Whole {
    width: i32,
    height: i32,
    scale: i32,
    opaque: bool,
    place: Option<Place>,
}

/// What the program has made of a surface.
#[derive(Clone, Debug, PartialEq)]
pub enum Role {
    Window(ToplevelSurface),
    Menu(PopupSurface),
}

/// A picture that is on its way to the screen: what is left of it.
struct Sending {
    begun: bool,
    parts: VecDeque<New>,
}

/// A rectangle that the screen does not have yet.
struct New {
    rect: Rect,
    /// All its pixels are this one, which is little to send.
    plain: Option<[u8; PIXEL]>,
}

impl New {
    /// About how many bytes of a message it takes, or less.
    fn size(&self) -> usize {
        self.plain.map_or(size(self.rect), |pixel| pixel.len())
    }

    /// Takes in the one to the right of it, if that is no worse than both alone.
    fn join(&mut self, next: &Self) -> bool {
        let (own, new) = (self.rect, next.rect);
        let is_beside = (own.y, own.height, own.right()) == (new.y, new.height, new.x);
        let joins = is_beside && self.plain == next.plain && size(own) + size(new) <= BYTES;
        if joins {
            self.rect.width += new.width;
        }
        joins
    }
}

pub struct Window {
    pub role: Role,
    pub facts: Facts,
    /// What its menus may cover, once the screen has said it.
    pub room: Option<Room>,
    /// Pixels for each point of the screen that it is on.
    pub scale: i32,
    /// A menu that the user closed. Its program is to let go of it, and nobody sees it anymore.
    pub is_dismissed: bool,
    /// The program has said all that it says of a window before it draws.
    pub is_ready: bool,
    /// The screen knows the facts as they are.
    pub told: bool,
    /// The screen knows that there is this window.
    pub known: bool,
    pub wishes: Vec<Wish>,
    /// With its pixels.
    pub cursor: Option<(Cursor, Vec<u8>)>,
    /// What the screen asked for and the program has not answered: its serial, and the screen's number.
    pub asked: VecDeque<(Serial, u64)>,
    /// What the program has taken with its next commit.
    pub acked: Option<u64>,
    answers: u64,
    /// That the last picture had.
    answered: u64,
    pub layout: Layout,
    dirty: Vec<bool>,
    /// The picture as the screen has it, or will with what is on its way.
    canvas: Vec<u8>,
    /// For the canvas of this layout, or a larger one.
    pub share: Option<[Share; 2]>,
    has: Option<Whole>,
    sending: Option<Sending>,
    number: u64,
    /// Pictures that are complete and not on the screen yet.
    on_the_way: usize,
    /// For the picture after the last one that was begun.
    pub callbacks: Vec<WlCallback>,
    /// For the one that is being sent.
    drawn: Vec<WlCallback>,
    /// When something of this window went out last.
    pub served: Instant,
}

impl Window {
    pub fn new(role: Role, facts: Facts) -> Self {
        Self {
            role,
            facts,
            room: None,
            scale: 1,
            is_dismissed: false,
            is_ready: false,
            told: false,
            known: false,
            wishes: Vec::new(),
            cursor: None,
            asked: VecDeque::new(),
            acked: None,
            answers: 0,
            answered: 0,
            layout: Layout::default(),
            dirty: Vec::new(),
            canvas: Vec::new(),
            share: None,
            has: None,
            sending: None,
            number: 0,
            on_the_way: 0,
            callbacks: Vec::new(),
            drawn: Vec::new(),
            served: Instant::now(),
        }
    }

    pub fn surface(&self) -> &WlSurface {
        match &self.role {
            Role::Window(toplevel) => toplevel.wl_surface(),
            Role::Menu(popup) => popup.wl_surface(),
        }
    }

    pub fn toplevel(&self) -> Option<&ToplevelSurface> {
        match &self.role {
            Role::Window(toplevel) => Some(toplevel),
            Role::Menu(_) => None,
        }
    }

    pub fn popup(&self) -> Option<&PopupSurface> {
        match &self.role {
            Role::Window(_) => None,
            Role::Menu(popup) => Some(popup),
        }
    }

    pub fn is_shown(&self) -> bool {
        self.layout.width > 0
    }

    /// Another screen: it knows nothing of what the last one was told. Returns the callbacks that
    /// waited for the last one.
    pub fn forget_screen(&mut self) -> Vec<WlCallback> {
        self.told = false;
        self.known = false;
        self.asked.clear();
        self.acked = None;
        (self.answers, self.answered) = (0, 0);
        self.has = None;
        self.canvas = Vec::new();
        self.sending = None;
        self.number = 0;
        self.on_the_way = 0;
        self.dirty.fill(true);
        std::mem::take(&mut self.drawn)
    }

    /// The screen has asked for something, and the program knows it by this serial. `None`: it is so
    /// already.
    pub fn ask(&mut self, serial: Option<Serial>, number: u64) {
        match (serial, self.asked.back_mut()) {
            (Some(serial), _) => self.asked.push_back((serial, number)),
            // It is what the program was asked for last, and did not take yet.
            (None, Some(last)) => last.1 = number,
            (None, None) if self.acked.is_some() => self.acked = Some(number),
            (None, None) => self.answers = number,
        }
    }

    /// The program has seen what was asked with this serial, and all before it.
    pub fn ack(&mut self, serial: Serial) {
        while let Some((asked, number)) = self.asked.front().copied() {
            if asked > serial {
                break;
            }
            self.acked = Some(number);
            self.asked.pop_front();
        }
    }

    pub fn wish(&mut self, wish: Wish) {
        if self.wishes.last() != Some(&wish) && self.wishes.len() < WISHES {
            self.wishes.push(wish);
        }
    }

    /// The program is done with a change: of the whole window, or of `drawn`, pixels of its surfaces.
    pub fn commit(&mut self, layout: Layout, drawn: &[(WlSurface, Rect)]) {
        if let Some(number) = self.acked.take() {
            self.answers = number;
        }
        if layout != self.layout {
            let tiles = tiles(layout.width) * tiles(layout.height);
            self.dirty.clear();
            self.dirty.resize(tiles, true);
            self.layout = layout;
            return;
        }
        for (surface, rect) in drawn {
            for piece in &self.layout.pieces {
                if piece.surface == *surface {
                    let own = with_states(surface, |data| surface::drawn(data).scale).max(1);
                    let at = rect
                        .scaled(self.layout.scale, own)
                        .moved(piece.at.x, piece.at.y);
                    let at = at.and(Rect::new(0, 0, self.layout.width, self.layout.height));
                    if at.is_empty() {
                        continue;
                    }
                    let across = tiles(self.layout.width);
                    for y in at.y / TILE..=(at.bottom() - 1) / TILE {
                        for x in at.x / TILE..=(at.right() - 1) / TILE {
                            self.dirty[long(y) * across + long(x)] = true;
                        }
                    }
                }
            }
        }
    }

    /// Begins a picture, if there is something new and the screen is not behind. Returns `true` if the
    /// program drew and nothing looks different: its callbacks are for the clock then.
    pub fn begin(&mut self) -> bool {
        if self.sending.is_some() || self.on_the_way >= ON_THE_WAY || !self.is_shown() {
            return false;
        }
        let Layout {
            width,
            height,
            scale,
            opaque,
            place,
            ..
        } = self.layout;
        let has = Some(Whole {
            width,
            height,
            scale,
            opaque,
            place,
        });
        let is_dirty = self.dirty.contains(&true);
        let same = self.has == has && self.answered == self.answers;
        if !is_dirty && same {
            return !self.callbacks.is_empty();
        }
        let is_other = |had: Whole| (had.width, had.height) != (width, height);
        let whole = self.has.is_none_or(is_other);
        if whole {
            self.canvas = vec![0; long(width) * long(height) * PIXEL];
            self.dirty.fill(true);
        }
        let parts = self.compare(whole);
        if parts.is_empty() && same {
            return !self.callbacks.is_empty();
        }
        self.has = has;
        self.answered = self.answers;
        self.number += 1;
        self.drawn.append(&mut self.callbacks);
        self.sending = Some(Sending {
            begun: false,
            parts,
        });
        false
    }

    /// Draws the tiles that may be new to the canvas. Returns what is new indeed, or with `whole` all.
    fn compare(&mut self, whole: bool) -> VecDeque<New> {
        let Self {
            layout,
            dirty,
            canvas,
            ..
        } = self;
        let across = tiles(layout.width);
        let stride = long(layout.width) * PIXEL;
        let mut parts: VecDeque<New> = VecDeque::new();
        let mut room = [0; (TILE * TILE) as usize * PIXEL];
        for (number, dirty) in dirty.iter_mut().enumerate() {
            if !std::mem::take(dirty) {
                continue;
            }
            let (x, y) = (number % across, number / across);
            let at = |tile: usize| i32::try_from(tile).expect("short") * TILE;
            let tile = Rect::new(at(x), at(y), TILE, TILE);
            let tile = tile.and(Rect::new(0, 0, layout.width, layout.height));
            let new = &mut room[..long(tile.width) * long(tile.height) * PIXEL];
            new.fill(0);
            for piece in &layout.pieces {
                if piece.at.meets(tile) {
                    with_states(&piece.surface, |data| {
                        let drawn = surface::drawn(data);
                        if !drawn.pixels.is_empty() {
                            surface::draw(&drawn, piece.at, layout.scale, tile, new);
                        }
                    });
                }
            }
            let row = long(tile.width) * PIXEL;
            // The part of the tile that is new: its first and last row, and pixel in a row.
            let mut changed: Option<[i32; 4]> = None;
            for (line, new) in (0..).zip(new.chunks_exact(row)) {
                let old = long(tile.y + line) * stride + long(tile.x) * PIXEL;
                let old = &mut canvas[old..][..row];
                if old == new {
                    continue;
                }
                let differs = |(old, new): (&[u8; PIXEL], &[u8; PIXEL])| old != new;
                let mut pixels = old
                    .as_chunks::<PIXEL>()
                    .0
                    .iter()
                    .zip(new.as_chunks::<PIXEL>().0);
                let short = |at: usize| i32::try_from(at).expect("in a tile");
                let first = short(pixels.clone().position(differs).expect("it is different"));
                let last = short(pixels.rposition(differs).expect("it is different"));
                let [left, _, right, _] = changed.unwrap_or([first, line, last, line]);
                let top = changed.map_or(line, |changed| changed[1]);
                changed = Some([left.min(first), top, right.max(last), line]);
                old.copy_from_slice(new);
            }
            let part = if whole {
                tile
            } else if let Some([left, top, right, bottom]) = changed {
                Rect::new(
                    tile.x + left,
                    tile.y + top,
                    right - left + 1,
                    bottom - top + 1,
                )
            } else {
                continue;
            };
            let part = New {
                rect: part,
                plain: plain(canvas, stride, part),
            };
            if !parts.back_mut().is_some_and(|last| last.join(&part)) {
                parts.push_back(part);
            }
        }
        parts
    }

    /// Bytes that are left to send of the picture that has begun, unpacked. `None`: there is none.
    pub fn left(&self) -> Option<usize> {
        let sending = self.sending.as_ref()?;
        Some(sending.parts.iter().map(New::size).sum())
    }

    /// Writes one message's worth of the picture to `out`. Returns the callbacks of the program if it may
    /// draw the next one.
    pub fn send(&mut self, out: &mut Vec<u8>) -> Vec<WlCallback> {
        let Some(sending) = &mut self.sending else {
            return Vec::new();
        };
        let (window, number) = (self.facts.window, self.number);
        let Whole {
            width,
            height,
            scale,
            opaque,
            place,
        } = self.has.expect("a picture has begun");
        if !std::mem::replace(&mut sending.begun, true) {
            let picture = FromGuest::Picture {
                window,
                number,
                width: short(width),
                height: short(height),
                scale: short(scale),
                opaque,
                answers: self.answered,
                place,
            };
            wire::encode(&picture, &[], out);
        }
        let (mut parts, mut bytes, mut looked_at) = (Vec::new(), Vec::new(), 0);
        while let Some(New { rect, .. }) = sending.parts.front() {
            // It may be that nothing of it can be packed.
            looked_at += size(*rect);
            let is_full = bytes.len() + size(*rect) > BYTES || parts.len() == PARTS;
            if is_full || (looked_at > LOOK && !parts.is_empty()) {
                break;
            }
            let rect = [rect.x, rect.y, rect.width, rect.height].map(short);
            parts.push(picture::pack(
                &self.canvas,
                long(width) * PIXEL,
                rect,
                &mut bytes,
            ));
            sending.parts.pop_front();
        }
        if !parts.is_empty() {
            wire::encode(&FromGuest::Parts { window, parts }, &bytes, out);
        }
        if !sending.parts.is_empty() {
            return Vec::new();
        }
        wire::encode(&FromGuest::Complete { window, number }, &[], out);
        self.sending = None;
        self.on_the_way += 1;
        self.may_draw()
    }

    /// The screen has this picture, and all before it.
    pub fn taken(&mut self, number: u64) -> Vec<WlCallback> {
        let complete = self.number - u64::from(self.sending.is_some());
        let left = complete.saturating_sub(number);
        let left = usize::try_from(left).unwrap_or(usize::MAX);
        self.on_the_way = self.on_the_way.min(left);
        self.may_draw()
    }

    fn may_draw(&mut self) -> Vec<WlCallback> {
        if self.sending.is_none() && self.on_the_way < ON_THE_WAY {
            std::mem::take(&mut self.drawn)
        } else {
            Vec::new()
        }
    }
}

/// How the window looks from what its surfaces are now. Without anything to show, nothing.
pub fn layout(surface: &WlSurface, geometry: Option<Rect>) -> Layout {
    let (covers, scale) = with_states(surface, |data| {
        let drawn = surface::drawn(data);
        let scale = drawn.scale.max(1);
        (
            Rect::new(0, 0, drawn.width, drawn.height).scaled(1, scale),
            scale,
        )
    });
    if covers.is_empty() {
        return Layout::default();
    }
    let geometry = geometry
        .filter(|geometry| !geometry.is_empty())
        .unwrap_or(covers);
    // A window is nowhere larger than what is in it.
    let pieces = surface::pieces(surface, (0, 0), 1);
    let all = pieces
        .iter()
        .map(|piece| piece.at)
        .fold(covers, Rect::around);
    let geometry = match geometry.and(all) {
        both if both.is_empty() => covers,
        both => both,
    };
    let most = i32::try_from(SIDE).expect("short") / scale;
    let geometry = Rect {
        width: geometry.width.min(most),
        height: geometry.height.min(most),
        ..geometry
    };
    let (width, height) = (geometry.width * scale, geometry.height * scale);
    if short(width) * short(height) > PIXELS {
        return Layout::default();
    }
    let origin = (geometry.x.saturating_neg(), geometry.y.saturating_neg());
    Layout {
        width,
        height,
        scale,
        origin,
        pieces: surface::pieces(surface, origin, scale),
        opaque: covers.and(geometry) == geometry
            && with_states(surface, |data| surface::is_opaque(data, geometry)),
        place: None,
    }
}

/// The pixel that all of the rectangle is, if there is one.
fn plain(pixels: &[u8], stride: usize, rect: Rect) -> Option<[u8; PIXEL]> {
    let (left, row) = (long(rect.x) * PIXEL, long(rect.width) * PIXEL);
    let rows = pixels[long(rect.y) * stride..].chunks(stride);
    let mut rows = rows.take(long(rect.height)).map(|all| &all[left..][..row]);
    let pixel = *pixels[long(rect.y) * stride + left..].first_chunk()?;
    let is_plain = |row: &[u8]| row.as_chunks().0.iter().all(|one| *one == pixel);
    rows.all(is_plain).then_some(pixel)
}

fn tiles(length: i32) -> usize {
    long((length + TILE - 1) / TILE)
}

fn size(rect: Rect) -> usize {
    long(rect.width) * long(rect.height) * PIXEL
}

fn long(length: i32) -> usize {
    usize::try_from(length).expect("it is in the picture")
}

fn short(length: i32) -> u32 {
    u32::try_from(length).expect("it is in the picture")
}
