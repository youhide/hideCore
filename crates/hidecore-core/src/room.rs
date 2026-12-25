//! Room on the computer's own disk, where the engine's is. An engine whose disk cannot grow any
//! more fails in the middle of a write: Linux tells who wrote only later, if at all, and Windows
//! even takes the whole disk away from it.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Less than this is little.
pub const LITTLE: u64 = 3 << 30;
/// This much is enough again. More than [`LITTLE`], so that it is not said over and over.
const ENOUGH: u64 = 4 << 30;
/// How much of what its programs wrote Linux may still have to write to the engine's disk on
/// Windows, once there is little room ([`Haste`]). It goes on with that when they are frozen: what
/// it runs in is WSL's, which nobody here can stop.
pub const UNWRITTEN: u64 = 1 << 30;
/// Less than this is as good as none. What the engine still has to write when it is stopped
/// fits in it.
pub const NONE: u64 = if cfg!(windows) {
    UNWRITTEN + (512 << 20)
} else {
    512 << 20
};
/// With this much the engine goes on.
const SOME: u64 = if cfg!(windows) { 2 << 30 } else { 1 << 30 };

/// How much is written at most in a second: a fast disk of its own.
const A_SECOND: u64 = 2 << 30;
const SOONEST: Duration = Duration::from_millis(250);
const LATEST: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomLeft {
    #[default]
    Enough,
    Little,
    /// The engine stands still until there is some.
    None,
}

impl RoomLeft {
    /// What is said of it.
    pub fn text(self) -> Option<&'static str> {
        match self {
            Self::Enough => None,
            Self::Little if cfg!(any(windows, target_os = "macos")) => Some(
                "This computer's disk has less than 3 GB left. When it is full, containers and \
                 machines stand still until there is room again.",
            ),
            Self::Little => Some(
                "This computer's disk has less than 3 GB left. When it is full, containers fail, \
                 and what they were writing may be lost.",
            ),
            Self::None if cfg!(windows) => Some(
                "This computer's disk is almost full. Containers and machines stand still, so \
                 that they lose nothing, and go on by themselves once 2 GB are free.",
            ),
            Self::None => Some(
                "This computer's disk is full. Containers and machines stand still, so that they \
                 lose nothing, and go on by themselves once 1 GB is free.",
            ),
        }
    }

    /// What `free` bytes are, after it was `self`. `stands_still` says whether the engine can
    /// wait for more, where there is next to none.
    pub fn next(self, free: u64, stands_still: bool) -> Self {
        let none = if self == Self::None { SOME } else { NONE };
        let little = if self == Self::Enough { LITTLE } else { ENOUGH };
        if stands_still && free < none {
            Self::None
        } else if free < little {
            Self::Little
        } else {
            Self::Enough
        }
    }
}

/// Whether Linux writes at once what its programs give it, on Windows. As it is, it keeps up to a
/// fifth of WSL's memory for later, and all of that still comes to the disk after they are frozen. To
/// have it keep only [`UNWRITTEN`] costs time with large files, so it is done only while there may
/// not be room for the rest.
#[derive(Clone, Copy, Debug)]
pub struct Haste {
    /// How much it keeps otherwise.
    keeps: u64,
    on: bool,
}

impl Haste {
    pub fn new(keeps: u64) -> Self {
        Self { keeps, on: false }
    }

    /// With `free` bytes left. Returns what is to change.
    pub fn next(&mut self, free: u64) -> Option<bool> {
        let below = if self.on { ENOUGH } else { LITTLE };
        let on = free < below.saturating_add(self.keeps);
        let changes = on != self.on;
        self.on = on;
        changes.then_some(on)
    }

    /// How much of what is free is not to be used up before it is asked again, beyond [`NONE`].
    pub fn reserve(&self) -> u64 {
        if self.on {
            return 0;
        }
        LITTLE.saturating_add(self.keeps) - NONE
    }
}

/// When to look again, after there were `free` bytes: before they can be used up.
pub fn look_again(free: u64) -> Duration {
    let millis = free.saturating_sub(NONE) / (A_SECOND / 1000);
    Duration::from_millis(millis).clamp(SOONEST, LATEST)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_not_said_over_and_over() {
        use RoomLeft::{Enough, Little, None};
        for (was, free, is) in [
            (Enough, 5 << 30, Enough),
            (Enough, LITTLE, Enough),
            (Enough, LITTLE - 1, Little),
            (Little, LITTLE + 1, Little),
            (Little, ENOUGH, Enough),
            (Little, NONE, Little),
            (Little, NONE - 1, None),
            (Enough, 0, None),
            (None, NONE + 1, None),
            (None, SOME, Little),
            (None, LITTLE + 1, Little),
            (None, ENOUGH, Enough),
        ] {
            assert_eq!(was.next(free, true), is, "{was:?} with {free}");
        }
        assert_eq!(Little.next(0, false), Little);
    }

    #[test]
    fn it_says_what_it_goes_by() {
        let little = RoomLeft::Little.text().unwrap();
        assert!(little.contains(&format!("{} GB", LITTLE >> 30)));
        let none = RoomLeft::None.text().unwrap();
        assert!(none.contains(&format!("{} GB", SOME >> 30)));
        assert_eq!(RoomLeft::Enough.text(), None);
    }

    #[test]
    fn it_makes_haste_only_with_little_room() {
        let mut haste = Haste::new(5 << 30);
        assert_eq!(haste.next(100 << 30), None);
        // Asked again before what it keeps has no room any more.
        let looks = |haste: &Haste, free: u64| look_again(free.saturating_sub(haste.reserve()));
        assert_eq!(looks(&haste, 100 << 30), LATEST);
        assert_eq!(looks(&haste, 8 << 30), SOONEST);
        assert_eq!(haste.next(8 << 30), None);
        assert_eq!(haste.next((8 << 30) - 1), Some(true));
        assert!(looks(&haste, 8 << 30) > SOONEST);
        assert_eq!(haste.next(0), None);
        assert_eq!(haste.next((9 << 30) - 1), None);
        assert_eq!(haste.next(9 << 30), Some(false));

        // Not known: always.
        assert_eq!(Haste::new(u64::MAX).next(100 << 30), Some(true));
    }

    #[test]
    fn the_less_there_is_the_sooner_it_looks() {
        assert_eq!(look_again(100 << 30), LATEST);
        assert_eq!(look_again(NONE + 1), SOONEST);
        assert_eq!(look_again(0), SOONEST);
        // Half of what there was cannot be gone before.
        let free = 8 << 30;
        assert!(look_again(free) < Duration::from_secs(4));
    }
}
