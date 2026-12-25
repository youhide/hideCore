use serde::{Deserialize, Serialize};

/// The computer's keyboard, for the programs to write with. The compositor makes the layout of it that
/// Linux programs know, and no layout of Linux's own is needed.
///
/// Keys that write nothing, such as Return, F5, Shift and the arrows, mean the same everywhere and are
/// not in here. Which key of a Mac is Ctrl, Alt or the one that reaches the third sign is up to the
/// screen's side: it says the code of the Linux key that is meant.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keyboard {
    pub keys: Vec<Key>,
    /// Milliseconds until a key that is held down repeats.
    pub delay: u32,
    /// How often a second it does then. 0: never.
    pub rate: u32,
}

/// What one key writes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Key {
    /// As Linux numbers it.
    pub code: u32,
    /// Alone, with Shift, with AltGr, and with both. AltGr is `KEY_RIGHTALT`, on a Mac Option.
    pub signs: [Option<Sign>; 4],
    /// With Caps Lock it writes as with Shift: a letter.
    pub caps: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sign {
    Writes(char),
    /// Waits for the next letter and goes on it: what it writes before a space, such as `´`.
    Dead(char),
}
