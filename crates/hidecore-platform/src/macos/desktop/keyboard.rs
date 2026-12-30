//! The Mac's keyboard, for Linux: which key is which, and what each writes.

use std::collections::BTreeSet;
use std::ffi::c_void;

use hidecore_desktop::{Key, Keyboard, Sign};
use objc2_app_kit::NSEvent;
use objc2_core_foundation::{CFData, CFRetained, CFString, CFType};

/// The Mac's number of each key that writes something, and Linux's. Both go by the place.
const WRITES: [(u16, u32); 49] = [
    // A to Z, by the rows of a US keyboard.
    (12, 16),
    (13, 17),
    (14, 18),
    (15, 19),
    (17, 20),
    (16, 21),
    (32, 22),
    (34, 23),
    (31, 24),
    (35, 25),
    (0, 30),
    (1, 31),
    (2, 32),
    (3, 33),
    (5, 34),
    (4, 35),
    (38, 36),
    (40, 37),
    (37, 38),
    (6, 44),
    (7, 45),
    (8, 46),
    (9, 47),
    (11, 48),
    (45, 49),
    (46, 50),
    // 1 to 0, and what is right of them.
    (18, 2),
    (19, 3),
    (20, 4),
    (21, 5),
    (23, 6),
    (22, 7),
    (26, 8),
    (28, 9),
    (25, 10),
    (29, 11),
    (27, 12),
    (24, 13),
    // Brackets, backslash, semicolon, quote, comma, period, slash.
    (33, 26),
    (30, 27),
    (42, 43),
    (41, 39),
    (39, 40),
    (43, 51),
    (47, 52),
    (44, 53),
    // Left of 1 or beside the left Shift: see `code`. Yen and the one before the right Shift.
    (50, 41),
    (93, 124),
    (94, 89),
];

/// The ISO key, which a US keyboard does not have.
const ISO: u16 = 10;

/// The others, which mean the same everywhere.
const DOES: [(u16, u32); 53] = [
    (36, 28),
    (48, 15),
    (49, 57),
    (51, 14),
    (53, 1),
    (117, 111),
    (115, 102),
    (119, 107),
    (116, 104),
    (121, 109),
    (123, 105),
    (124, 106),
    (125, 108),
    (126, 103),
    (57, 58),
    (114, 110),
    // F1 to F20.
    (122, 59),
    (120, 60),
    (99, 61),
    (118, 62),
    (96, 63),
    (97, 64),
    (98, 65),
    (100, 66),
    (101, 67),
    (109, 68),
    (103, 87),
    (111, 88),
    (105, 183),
    (107, 184),
    (113, 185),
    (106, 186),
    (64, 187),
    (79, 188),
    (80, 189),
    (90, 190),
    // The number pad: 0 to 9, then . * + / - = and Enter.
    (82, 82),
    (83, 79),
    (84, 80),
    (85, 81),
    (86, 75),
    (87, 76),
    (88, 77),
    (89, 71),
    (91, 72),
    (92, 73),
    (65, 83),
    (67, 55),
    (69, 78),
    (75, 98),
    (78, 74),
    (81, 117),
    (76, 96),
];

pub const CAPS_LOCK: u32 = 58;
/// The Mac's number of it.
pub const CAPS_LOCK_HERE: u32 = 57;
const CTRL: [u32; 2] = [29, 97];
const SHIFTS: [u32; 2] = [42, 54];
const ALT: u32 = 56;
const ALT_GR: u32 = 100;

/// The bits of an event that say which keys that change others are down: one for either of two, and
/// one for the left and the right, each with what it is in Linux. ⌘C is to copy, and Ctrl+C to end a
/// program in a terminal, so both are Ctrl. The right Option reaches the third sign, as AltGr does,
/// and the left one is Alt, for menus and shortcuts.
const CHANGES: [(usize, [(usize, u32); 2]); 4] = [
    (1 << 20, [(0x0008, CTRL[0]), (0x0010, CTRL[1])]),
    (1 << 18, [(0x0001, CTRL[0]), (0x2000, CTRL[1])]),
    (1 << 17, [(0x0002, SHIFTS[0]), (0x0004, SHIFTS[1])]),
    (1 << 19, [(0x0020, ALT), (0x0040, ALT_GR)]),
];

/// The keys that change others and are down, by the flags of an event, and by what was down before.
///
/// Only a keyboard says which of two it is. A program that types for the user does not, nor does one
/// who works on this Mac from another: then it is the one that is down already, or the left one.
pub fn changing(flags: usize, before: &BTreeSet<u32>) -> BTreeSet<u32> {
    let mut down = BTreeSet::new();
    for (either, two) in CHANGES {
        let is_down = |(bit, _): &(usize, u32)| flags & bit != 0;
        if two.iter().any(is_down) {
            down.extend(two.into_iter().filter(is_down).map(|(_, code)| code));
        } else if flags & either != 0 {
            let codes = two.map(|(_, code)| code);
            let held = codes.into_iter().find(|code| before.contains(code));
            down.insert(held.unwrap_or(codes[0]));
        }
    }
    down
}

pub fn changes(code: u32) -> bool {
    let mut all = CHANGES.iter().flat_map(|(_, two)| two);
    all.any(|(_, changes)| *changes == code)
}

/// Which key of Linux's one of the Mac's is. On an ISO keyboard macOS has the one left of 1 and the one
/// beside the left Shift the other way around.
pub fn code(mac: u16, is_iso: bool) -> Option<u32> {
    match (mac, is_iso) {
        (ISO, true) => return Some(41),
        (50, true) | (ISO, false) => return Some(86),
        _ => {}
    }
    let mut all = WRITES.iter().chain(&DOES);
    all.find(|(key, _)| *key == mac).map(|(_, code)| *code)
}

type Layout = CFRetained<CFData>;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyUnicodeKeyLayoutData: &'static CFString;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> *mut CFType;
    fn TISGetInputSourceProperty(source: *const CFType, name: &CFString) -> *const CFData;
    fn LMGetKbdType() -> u8;
    fn KBGetLayoutType(kind: i16) -> u32;
    fn UCKeyTranslate(
        layout: *const c_void,
        key: u16,
        action: u16,
        modifiers: u32,
        keyboard: u32,
        options: u32,
        dead: *mut u32,
        room: usize,
        length: *mut usize,
        text: *mut u16,
    ) -> i32;
}

/// Whether the keyboard that was used last has the key beside the left Shift. On the main thread.
pub fn is_iso() -> bool {
    // SAFETY: two questions with plain numbers.
    unsafe { KBGetLayoutType(LMGetKbdType().into()) == u32::from_be_bytes(*b"ISO ") }
}

/// The layout that the user chose. `None`: the system does not say. On the main thread, as the
/// framework demands.
pub fn keyboard() -> Option<Keyboard> {
    let layout = layout()?;
    let is_iso = is_iso();
    let macs = WRITES.iter().map(|(mac, _)| *mac).chain([ISO]);
    let keys = macs.filter_map(|mac| {
        let sign = |modifiers| writes(&layout, mac, modifiers);
        let signs = [0, SHIFT, OPTION, SHIFT | OPTION].map(sign);
        (signs != [None; 4]).then(|| Key {
            code: code(mac, is_iso).expect("one of these"),
            caps: signs[0] != signs[1] && sign(CAPS) == signs[1],
            signs,
        })
    });
    let milliseconds = |seconds: f64| (seconds * 1000.).clamp(0., 60_000.) as u32;
    let every = NSEvent::keyRepeatInterval();
    Some(Keyboard {
        keys: keys.collect(),
        delay: milliseconds(NSEvent::keyRepeatDelay()),
        // Turned off, it is as good as never.
        rate: if every > 1. {
            0
        } else {
            (1. / every.max(0.005)) as u32
        },
    })
}

fn layout() -> Option<Layout> {
    // SAFETY: the source is ours to let go of, and its layout is kept by itself then.
    unsafe {
        let source = std::ptr::NonNull::new(TISCopyCurrentKeyboardLayoutInputSource())?;
        let source = CFRetained::from_raw(source);
        let layout = TISGetInputSourceProperty(&*source, kTISPropertyUnicodeKeyLayoutData);
        let layout = std::ptr::NonNull::new(layout.cast_mut())?;
        Some(CFRetained::retain(layout))
    }
}

/// As `UCKeyTranslate` has them: a byte of the flags that events had once.
const SHIFT: u32 = 2;
const CAPS: u32 = 4;
const OPTION: u32 = 8;

fn writes(layout: &Layout, mac: u16, modifiers: u32) -> Option<Sign> {
    const SPACE: u16 = 49;
    let mut dead = 0;
    if let Some(sign) = translate(layout, mac, modifiers, &mut dead) {
        return Some(Sign::Writes(sign));
    }
    if dead == 0 {
        return None;
    }
    translate(layout, SPACE, 0, &mut dead).map(Sign::Dead)
}

fn translate(layout: &Layout, mac: u16, modifiers: u32, dead: &mut u32) -> Option<char> {
    const DOWN: u16 = 0;
    let (mut text, mut length) = ([0_u16; 8], 0);
    // SAFETY: a layout as the system gave it, and room for as many as is said.
    let failed = unsafe {
        let keyboard = LMGetKbdType().into();
        let (layout, room) = (layout.byte_ptr().cast(), text.len());
        let (length, text) = (&raw mut length, text.as_mut_ptr());
        UCKeyTranslate(
            layout, mac, DOWN, modifiers, keyboard, 0, dead, room, length, text,
        )
    };
    if failed != 0 {
        return None;
    }
    let text = text.get(..length)?;
    let mut signs = char::decode_utf16(text.iter().copied());
    let sign = signs.next()?.ok()?;
    // A key that writes two at once has no place in Linux's layouts.
    (signs.next().is_none() && !sign.is_control()).then_some(sign)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn each_key_is_one_of_linux() {
        for is_iso in [false, true] {
            let all = WRITES.iter().chain(&DOES).map(|(mac, _)| *mac).chain([ISO]);
            let codes: Vec<_> = all.map(|mac| code(mac, is_iso).unwrap()).collect();
            let different: HashSet<_> = codes.iter().collect();
            assert_eq!(different.len(), codes.len(), "{is_iso}");
        }
        // Q, Return and the left arrow.
        assert_eq!(
            [12, 36, 123].map(|mac| code(mac, false)),
            [Some(16), Some(28), Some(105)]
        );
        assert_eq!(code(200, false), None);
    }

    #[test]
    fn command_and_control_are_ctrl() {
        let none = BTreeSet::new();
        assert_eq!(changing(0x10_0008, &none), BTreeSet::from([29]));
        assert_eq!(changing(0x14_0009, &none), BTreeSet::from([29]));
        assert_eq!(changing(0xA_0042, &none), BTreeSet::from([42, 100]));
        assert_eq!(changing(0x1_0000, &none), none);
        assert!(changes(29) && !changes(30));
    }

    #[test]
    fn one_of_two_is_down_when_nobody_says_which() {
        let none = BTreeSet::new();
        assert_eq!(changing(0x2_0000, &none), BTreeSet::from([42]));
        assert_eq!(changing(0x10_0000, &none), BTreeSet::from([29]));
        let right = BTreeSet::from([100, 54, 30]);
        assert_eq!(changing(0xA_0000, &right), BTreeSet::from([54, 100]));
        // One that is said counts more.
        assert_eq!(changing(0x2_0002, &right), BTreeSet::from([42]));
    }

    #[test]
    fn the_layout_of_this_mac_writes_letters() {
        // A Mac without a screen has none.
        let Some(keyboard) = keyboard() else { return };
        let letters = keyboard.keys.iter().filter(|key| key.caps).count();
        assert!(keyboard.keys.len() >= 40, "{keyboard:?}");
        assert!(letters >= 20, "{keyboard:?}");
    }
}
