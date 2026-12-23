//! The drawing in the menu bar or the tray, and how it moves: the logo's three cells,
//! and the core, which one of them has. The core goes from cell to cell while hideCore
//! works, and comes to rest in the lowest, where the logo has it.
//!
//! Every system shows the same frames, each in its own way: as pixels, or as SVG files
//! that a panel draws in its color.

use std::collections::VecDeque;
use std::f32::consts::{PI, TAU};
use std::time::Duration;

/// How long a frame shows.
pub const STEP: Duration = Duration::from_millis(83);

/// The middles of the cells, on the logo's canvas: left, right, and the lowest.
const CELLS: [(f32, f32); 3] = [(403.8, 440.0), (620.2, 440.0), (512.0, 627.0)];
/// The part of that canvas in the icon: its corner, and its side.
const CORNER: (f32, f32) = (290.0, 311.0);
const SIDE: f32 = 444.0;
/// From a cell's middle to where its corners would be, if they were not round.
const RADIUS: f32 = 110.93;
const ROUND: f32 = 6.0;
const CORE: f32 = 39.1;
/// How far the sides of a hexagon are, for a radius of one.
const FLAT: f32 = 0.866_025_4;

/// The lowest cell, by its place in [`CELLS`].
const LOWEST: usize = 2;
/// Asleep, all three are this faint.
const FAINT: f32 = 0.4;

/// One cell in a frame, in hundredths: frames that look the same are the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cell {
    light: u8,
    size: u8,
    core: u8,
}

impl Cell {
    fn new(light: f32, size: f32, core: f32) -> Self {
        let hundredths = |part: f32| (part * 100.0).round().clamp(0.0, 200.0) as u8;
        Self {
            light: hundredths(light.min(1.0)),
            size: hundredths(size),
            core: hundredths(core.min(1.0)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame([Cell; 3]);

impl Frame {
    /// All alike, with the core where the logo has it.
    fn still(light: f32) -> Self {
        Self(std::array::from_fn(|cell| {
            Cell::new(light, 1.0, if cell == LOWEST { 1.0 } else { 0.0 })
        }))
    }

    pub fn awake() -> Self {
        Self::still(1.0)
    }

    pub fn asleep() -> Self {
        Self::still(FAINT)
    }

    /// How much of each pixel it covers, row by row, `side` pixels wide and high.
    pub fn cover(&self, side: u32) -> Vec<u8> {
        let pixel = SIDE / side as f32;
        let at = |step: u32, corner: f32| corner + (step as f32 + 0.5) * pixel;
        let mut cover = Vec::with_capacity((side * side) as usize);
        for y in 0..side {
            for x in 0..side {
                let point = (at(x, CORNER.0), at(y, CORNER.1));
                let cells = self.0.iter().zip(CELLS);
                let part = cells.map(|(cell, middle)| cell.covers(middle, point, pixel));
                cover.push((part.fold(0.0, f32::max) * 255.0).round() as u8);
            }
        }
        cover
    }

    /// By what it looks like, so that a file with this name never has to change.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn name(&self) -> String {
        let parts = self
            .0
            .iter()
            .flat_map(|cell| [cell.light, cell.size, cell.core]);
        parts.map(|part| format!("{part:02x}")).collect()
    }

    /// For a panel that gives the shapes its own color: GNOME gives it to every shape,
    /// and KDE to what has this style. Neither does so with strokes.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn svg(&self) -> String {
        let cells = self.0.iter().zip(CELLS).map(|(cell, middle)| {
            let light = f32::from(cell.light) / 100.0;
            let path = cell.path(middle);
            format!("    <path opacity=\"{light}\" d=\"{path}\"/>\n")
        });
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\" \
             viewBox=\"0 0 16 16\">\n  <style type=\"text/css\" \
             id=\"current-color-scheme\">.ColorScheme-Text {{ color: #232629; }}</style>\n  \
             <g class=\"ColorScheme-Text\" fill=\"currentColor\" fill-rule=\"evenodd\">\n\
             {}  </g>\n</svg>\n",
            cells.collect::<String>()
        )
    }
}

impl Cell {
    fn size(self) -> f32 {
        f32::from(self.size) / 100.0
    }

    fn core(self) -> f32 {
        CORE * self.size() * f32::from(self.core) / 100.0
    }

    fn covers(self, middle: (f32, f32), point: (f32, f32), pixel: f32) -> f32 {
        let from = (point.0 - middle.0, point.1 - middle.1);
        let inside = |beyond: f32| (0.5 - beyond / pixel).clamp(0.0, 1.0);
        let round = ROUND * self.size();
        let cell = inside(beyond(from, RADIUS * self.size() - round / FLAT) - round);
        let core = match self.core() {
            0.0 => 0.0,
            radius => inside(beyond(from, radius)),
        };
        cell * (1.0 - core) * f32::from(self.light) / 100.0
    }

    /// On a canvas of 16 by 16.
    fn path(self, middle: (f32, f32)) -> String {
        let scale = 16.0 / SIDE;
        let place = |(x, y): (f32, f32)| {
            let x = (middle.0 + x - CORNER.0) * scale;
            let y = (middle.1 + y - CORNER.1) * scale;
            format!("{x:.3} {y:.3}")
        };
        let round = ROUND * self.size();
        // How far from its corner a side begins to bend.
        let bend = round * (PI / 6.0).tan();
        let radius = RADIUS * self.size();
        let mut path = String::new();
        for side in 0..6 {
            let (corner, next) = (corner(side, radius), corner(side + 1, radius));
            let along = ((next.0 - corner.0) / radius, (next.1 - corner.1) / radius);
            let begin = (corner.0 + along.0 * bend, corner.1 + along.1 * bend);
            let end = (next.0 - along.0 * bend, next.1 - along.1 * bend);
            if side == 0 {
                path = format!("M{}", place(begin));
            } else {
                let round = round * scale;
                path += &format!("A{round:.3} {round:.3} 0 0 1 {}", place(begin));
            }
            path += &format!("L{}", place(end));
        }
        path += "Z";
        if self.core > 0 {
            for side in 0..6 {
                let letter = if side == 0 { 'M' } else { 'L' };
                path += &format!("{letter}{}", place(corner(side, self.core())));
            }
            path += "Z";
        }
        path
    }
}

/// A corner of a hexagon that stands on one, from its middle, clockwise from the top.
fn corner(which: u8, radius: f32) -> (f32, f32) {
    let (sine, cosine) = (f32::from(which) * PI / 3.0 - PI / 2.0).sin_cos();
    (radius * cosine, radius * sine)
}

/// How far a point is beyond the edge of such a hexagon; below zero inside it.
fn beyond(from: (f32, f32), radius: f32) -> f32 {
    let from = (from.0.abs(), from.1.abs());
    // Its side, and the slope to the top.
    let over = (from.0 - radius * FLAT).max(from.0 * 0.5 + from.1 * FLAT - radius * FLAT);
    if over <= 0.0 {
        return over;
    }
    // Outside, the nearest may be a corner.
    let corners = [(0.0, radius), (radius * FLAT, radius * 0.5)];
    let near = |(a, b): ((f32, f32), (f32, f32))| {
        let along = (b.0 - a.0, b.1 - a.1);
        let to = (from.0 - a.0, from.1 - a.1);
        let part = (to.0 * along.0 + to.1 * along.1) / (along.0.powi(2) + along.1.powi(2));
        let part = part.clamp(0.0, 1.0);
        (to.0 - along.0 * part).hypot(to.1 - along.1 * part)
    };
    let below = (radius * FLAT, 0.0);
    near((corners[0], corners[1])).min(near((corners[1], below)))
}

/// From zero to one, slow at both ends.
fn ease(part: f32) -> f32 {
    let part = part.clamp(0.0, 1.0);
    part * part * (3.0 - 2.0 * part)
}

/// What the icon does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Motion {
    /// The cells come one by one, and the core with the newest.
    Gather,
    /// They go again, to come once more.
    Scatter,
    /// The core runs around.
    Work,
    /// Each cell hops as the core comes through it.
    Hop,
    /// The lowest cell goes out and comes back, three times.
    Blink,
    Faint,
    Brighten,
}

impl Motion {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    const ALL: [Self; 7] = [
        Self::Gather,
        Self::Scatter,
        Self::Work,
        Self::Hop,
        Self::Blink,
        Self::Faint,
        Self::Brighten,
    ];

    fn frames(self) -> Vec<Frame> {
        let (count, frame): (u8, fn(f32) -> Frame) = match self {
            Self::Gather => (28, gather),
            Self::Scatter => (4, scatter),
            Self::Work => (24, work),
            Self::Hop => (14, hop),
            Self::Blink => (12, blink),
            Self::Faint => (6, |part| Frame::still(1.0 - (1.0 - FAINT) * ease(part))),
            Self::Brighten => (3, |part| Frame::still(FAINT + (1.0 - FAINT) * ease(part))),
        };
        let part = |step: u8| f32::from(step) / f32::from(count);
        // The last is where it ends.
        (1..=count).map(|step| frame(part(step))).collect()
    }
}

fn gather(part: f32) -> Frame {
    // The rest of the time all three are there.
    const COMES: [f32; 3] = [0.0, 0.24, 0.48];
    Frame(std::array::from_fn(|cell| {
        let since = part - COMES[cell];
        let there = ease(since / 0.14);
        let next = COMES.get(cell + 1);
        let gone = next.map_or(0.0, |next| ease((part - next) / 0.14));
        let hop = 0.1 * (PI * (since / 0.2).clamp(0.0, 1.0)).sin();
        Cell::new(
            0.18 + 0.82 * there,
            0.86 + 0.14 * there + hop,
            there * (1.0 - gone),
        )
    }))
}

fn scatter(part: f32) -> Frame {
    let left = 1.0 - ease(part);
    Frame(std::array::from_fn(|cell| {
        let core = if cell == LOWEST { left } else { 0.0 };
        Cell::new(0.18 + 0.82 * left, 0.86 + 0.14 * left, core)
    }))
}

fn work(part: f32) -> Frame {
    // Clockwise from the lowest: which stop each cell is.
    const STOP: [f32; 3] = [1.0, 2.0, 0.0];
    Frame(std::array::from_fn(|cell| {
        let away = (part * 3.0 - STOP[cell]).rem_euclid(3.0);
        let away = away.min(3.0 - away);
        let has = ease(0.5 + (0.5 - away) * 2.6);
        // It begins and ends as the icon rests: all three lit.
        let rest = 1.0 - ease(part.min(1.0 - part) * 8.0);
        Cell::new((FAINT + (1.0 - FAINT) * has).max(rest), 1.0, has)
    }))
}

fn hop(part: f32) -> Frame {
    const COMES: [f32; 3] = [0.0, 0.25, 0.5];
    Frame(std::array::from_fn(|cell| {
        let since = part - COMES[cell];
        let there = ease(since / 0.14);
        let core = match COMES.get(cell + 1) {
            Some(next) => there * (1.0 - ease((part - next) / 0.14)),
            // It is there from before, and leaves as the first one hops.
            None => there.max(1.0 - ease(part / 0.14)),
        };
        let turn = (since / 0.42).clamp(0.0, 1.0);
        let deep = if turn < 0.5 { 0.2 } else { 0.1 };
        Cell::new(1.0, 1.0 - deep * (TAU * turn).sin(), core)
    }))
}

fn blink(part: f32) -> Frame {
    let mut frame = Frame::awake();
    // Out for two frames, and back for two.
    if (part * 6.0).ceil() as u8 % 2 == 1 {
        frame.0[LOWEST].light = 12;
    }
    frame
}

/// Every frame there is, each once: a panel wants them as files.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn all() -> Vec<Frame> {
    let moving = Motion::ALL.into_iter().flat_map(Motion::frames);
    let mut all = Vec::new();
    for frame in [Frame::awake(), Frame::asleep()].into_iter().chain(moving) {
        if !all.contains(&frame) {
            all.push(frame);
        }
    }
    all
}

/// What the engine is at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mood {
    #[default]
    Asleep,
    Starting,
    Awake,
    Working,
}

/// Something that is told once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Event {
    /// A container or a machine runs that did not.
    Up,
    /// One ended by itself, and not well.
    Failed,
}

/// Which frame comes next. A motion always ends before another begins.
pub struct Player {
    mood: Mood,
    event: Option<Event>,
    ahead: VecDeque<Frame>,
    lit: bool,
    /// The user wants nothing to move.
    still: bool,
}

impl Player {
    pub fn new(mood: Mood) -> Self {
        Self {
            mood,
            event: None,
            ahead: VecDeque::new(),
            lit: matches!(mood, Mood::Awake | Mood::Working),
            still: false,
        }
    }

    pub fn set(&mut self, mood: Mood, still: bool) {
        (self.mood, self.still) = (mood, still);
    }

    /// The worst of what waits is told.
    pub fn tell(&mut self, event: Event) {
        self.event = self.event.max(Some(event));
    }

    /// What shows when nothing moves.
    pub fn rest(&self) -> Frame {
        if self.lit {
            Frame::awake()
        } else {
            Frame::asleep()
        }
    }

    /// `None` once it is at rest.
    pub fn next(&mut self) -> Option<Frame> {
        if self.still {
            // It may be asked for in the middle of a motion.
            let moved = !self.ahead.is_empty();
            self.ahead.clear();
            self.event = None;
            let lit = matches!(self.mood, Mood::Awake | Mood::Working);
            let changed = std::mem::replace(&mut self.lit, lit) != lit;
            return (changed || moved).then(|| self.rest());
        }
        if self.ahead.is_empty() {
            for motion in self.plan() {
                self.ahead.extend(motion.frames());
            }
        }
        self.ahead.pop_front()
    }

    fn plan(&mut self) -> Vec<Motion> {
        let was = self.lit;
        self.lit = self.mood != Mood::Asleep;
        match self.mood {
            Mood::Asleep => {
                self.event = None;
                if was { vec![Motion::Faint] } else { Vec::new() }
            }
            Mood::Starting if was => vec![Motion::Scatter, Motion::Gather],
            Mood::Starting => vec![Motion::Gather],
            Mood::Awake | Mood::Working if !was => vec![Motion::Brighten],
            Mood::Awake | Mood::Working => match self.event.take() {
                Some(Event::Up) => vec![Motion::Hop],
                Some(Event::Failed) => vec![Motion::Blink],
                None if self.mood == Mood::Working => vec![Motion::Work],
                None => Vec::new(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(player: &mut Player) -> Vec<Frame> {
        std::iter::from_fn(|| player.next()).take(200).collect()
    }

    #[test]
    fn the_core_is_never_lost_and_every_motion_ends_at_rest() {
        for motion in Motion::ALL {
            let frames = motion.frames();
            let last = *frames.last().unwrap();
            match motion {
                Motion::Scatter => assert_eq!(last.0.map(|cell| cell.light), [18; 3]),
                Motion::Faint => assert_eq!(last, Frame::asleep()),
                _ => assert_eq!(last, Frame::awake(), "{motion:?}"),
            }
            if matches!(motion, Motion::Work | Motion::Hop) {
                for frame in frames {
                    let cores: u32 = frame.0.iter().map(|cell| u32::from(cell.core)).sum();
                    assert!((85..=115).contains(&cores), "{motion:?}: {frame:?}");
                }
            }
        }
    }

    #[test]
    fn while_it_works_each_cell_has_the_core_in_turn() {
        let frames = Motion::Work.frames();
        let holder = |frame: &Frame| (0..3).find(|&cell| frame.0[cell].core > 90);
        let mut turns: Vec<_> = frames.iter().filter_map(holder).collect();
        turns.dedup();
        assert_eq!(turns, [2, 0, 1, 2]);
    }

    #[test]
    fn it_rests_when_there_is_nothing_to_tell() {
        let mut player = Player::new(Mood::Awake);
        assert_eq!(play(&mut player), []);
        player.tell(Event::Up);
        assert_eq!(play(&mut player), Motion::Hop.frames());
        // What went wrong comes before what went well.
        player.tell(Event::Failed);
        player.tell(Event::Up);
        assert_eq!(play(&mut player), Motion::Blink.frames());

        player.set(Mood::Asleep, false);
        assert_eq!(play(&mut player).last(), Some(&Frame::asleep()));
        assert_eq!(player.rest(), Frame::asleep());
        // Nothing moves in its sleep.
        player.tell(Event::Up);
        assert_eq!(play(&mut player), []);
    }

    #[test]
    fn work_goes_on_until_it_is_done_and_then_ends_its_round() {
        let mut player = Player::new(Mood::Awake);
        player.set(Mood::Working, false);
        assert_eq!(play(&mut player).len(), 200);
        player.set(Mood::Awake, false);
        assert_eq!(play(&mut player).last(), Some(&Frame::awake()));
        assert_eq!(player.next(), None);
    }

    #[test]
    fn who_wants_no_motion_sees_only_whether_it_sleeps() {
        let mut player = Player::new(Mood::Asleep);
        player.set(Mood::Starting, true);
        assert_eq!(play(&mut player), []);
        player.set(Mood::Working, true);
        player.tell(Event::Up);
        assert_eq!(play(&mut player), [Frame::awake()]);
        player.set(Mood::Asleep, true);
        assert_eq!(play(&mut player), [Frame::asleep()]);
    }

    #[test]
    fn a_motion_ends_where_none_is_wanted_any_more() {
        let mut player = Player::new(Mood::Awake);
        player.set(Mood::Working, false);
        assert_ne!(
            (0..3).fold(None, |_, _| player.next()),
            Some(Frame::awake())
        );
        player.set(Mood::Working, true);
        assert_eq!(play(&mut player), [Frame::awake()]);
        player.set(Mood::Working, false);
        assert_eq!(play(&mut player).len(), 200);
    }

    #[test]
    fn at_rest_it_is_the_logo() {
        let png = include_bytes!("../../../../assets/icons/menu-bar.png");
        let logo = image::load_from_memory(png).unwrap().into_rgba8();
        let ours = Frame::awake().cover(logo.width());
        for (pixel, ours) in logo.pixels().zip(ours) {
            assert!(pixel.0[3].abs_diff(ours) < 40, "{} {ours}", pixel.0[3]);
        }
    }

    #[test]
    fn a_panel_gets_every_frame_once() {
        let all = all();
        let mut names: Vec<_> = all.iter().map(Frame::name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), all.len());
        assert!(all.len() < 100, "{}", all.len());
        let svg = Frame::awake().svg();
        assert_eq!(svg.matches("<path").count(), 3);
        // The core is a hole in one of them.
        assert_eq!(svg.matches('Z').count(), 4);
        assert!(!svg.contains("NaN"));
    }
}
