//! The layout of the Mac's keyboard, as Linux programs read one.

use std::fmt::Write as _;
use std::path::Path;
use std::{fs, io};

use hidecore_desktop::{Key, Keyboard, Sign};

/// libxkbcommon numbers keys as X11 did.
pub const FIRST: u32 = 8;

/// The highest key that programs with X11's numbers know.
pub const LAST: u32 = 255 - FIRST;

/// Smithay makes a keyboard only from a layout with a name. So there is one with nothing in it, which
/// no program gets to see: the Mac's comes before the first of them.
const EMPTY: [(&str, &str); 5] = [
    (
        "rules/evdev",
        "! model = keycodes types compat\n  * = none none none\n! layout = symbols\n  * = none\n",
    ),
    (
        "keycodes/none",
        "default xkb_keycodes \"none\" { <A> = 38; };\n",
    ),
    (
        "types/none",
        "default xkb_types \"none\" { type \"ONE_LEVEL\" { modifiers = none; }; };\n",
    ),
    ("compat/none", "default xkb_compatibility \"none\" { };\n"),
    (
        "symbols/none",
        "default xkb_symbols \"none\" { key <A> { [ a ] }; };\n",
    ),
];

/// Writes that layout. `XKB_CONFIG_ROOT` has to name the folder.
pub fn write_empty(folder: &Path) -> io::Result<()> {
    for (file, text) in EMPTY {
        let file = folder.join(file);
        fs::create_dir_all(file.parent().expect("each is in a folder"))?;
        fs::write(file, text)?;
    }
    Ok(())
}

/// Keys that do the same on each keyboard, and what xkb calls that.
const SAME: [(u32, &str); 87] = [
    (1, "Escape"),
    (14, "BackSpace"),
    (15, "Tab, ISO_Left_Tab"),
    (28, "Return"),
    (29, "Control_L"),
    (42, "Shift_L"),
    (54, "Shift_R"),
    (55, "KP_Multiply"),
    (56, "Alt_L"),
    (57, "space"),
    (58, "Caps_Lock"),
    (59, "F1"),
    (60, "F2"),
    (61, "F3"),
    (62, "F4"),
    (63, "F5"),
    (64, "F6"),
    (65, "F7"),
    (66, "F8"),
    (67, "F9"),
    (68, "F10"),
    (69, "Num_Lock"),
    (70, "Scroll_Lock"),
    // A Mac has no Num Lock: these are always digits.
    (71, "KP_7"),
    (72, "KP_8"),
    (73, "KP_9"),
    (74, "KP_Subtract"),
    (75, "KP_4"),
    (76, "KP_5"),
    (77, "KP_6"),
    (78, "KP_Add"),
    (79, "KP_1"),
    (80, "KP_2"),
    (81, "KP_3"),
    (82, "KP_0"),
    (83, "KP_Decimal"),
    (87, "F11"),
    (88, "F12"),
    (96, "KP_Enter"),
    (97, "Control_R"),
    (98, "KP_Divide"),
    (99, "Print"),
    (100, "ISO_Level3_Shift"),
    (102, "Home"),
    (103, "Up"),
    (104, "Prior"),
    (105, "Left"),
    (106, "Right"),
    (107, "End"),
    (108, "Down"),
    (109, "Next"),
    (110, "Insert"),
    (111, "Delete"),
    (113, "XF86AudioMute"),
    (114, "XF86AudioLowerVolume"),
    (115, "XF86AudioRaiseVolume"),
    (117, "KP_Equal"),
    (119, "Pause"),
    (121, "KP_Separator"),
    (125, "Super_L"),
    (126, "Super_R"),
    (127, "Menu"),
    (128, "Cancel"),
    (129, "Redo"),
    (131, "Undo"),
    (133, "XF86Copy"),
    (135, "XF86Paste"),
    (136, "Find"),
    (137, "XF86Cut"),
    (138, "Help"),
    (158, "XF86Back"),
    (159, "XF86Forward"),
    (163, "XF86AudioNext"),
    (164, "XF86AudioPlay"),
    (165, "XF86AudioPrev"),
    (183, "F13"),
    (184, "F14"),
    (185, "F15"),
    (186, "F16"),
    (187, "F17"),
    (188, "F18"),
    (189, "F19"),
    (190, "F20"),
    (191, "F21"),
    (192, "F22"),
    (193, "F23"),
    (194, "F24"),
];

const TYPES: &str = r#"
xkb_types "mac" {
  virtual_modifiers NumLock, Alt, Super, LevelThree;
  type "ONE_LEVEL" { modifiers = none; level_name[Level1] = "Any"; };
  type "TWO_LEVEL" {
    modifiers = Shift;
    map[Shift] = Level2;
    level_name[Level1] = "Base"; level_name[Level2] = "Shift";
  };
  type "SIGN" {
    modifiers = Shift + LevelThree;
    map[Shift] = Level2; map[LevelThree] = Level3; map[Shift + LevelThree] = Level4;
    level_name[Level1] = "Base"; level_name[Level2] = "Shift";
    level_name[Level3] = "AltGr"; level_name[Level4] = "Shift AltGr";
  };
  type "LETTER" {
    modifiers = Shift + Lock + LevelThree;
    map[Shift] = Level2; map[Lock] = Level2; map[Shift + Lock] = Level2;
    map[LevelThree] = Level3; map[Shift + LevelThree] = Level4;
    map[Lock + LevelThree] = Level4; map[Shift + Lock + LevelThree] = Level4;
    level_name[Level1] = "Base"; level_name[Level2] = "Shift";
    level_name[Level3] = "AltGr"; level_name[Level4] = "Shift AltGr";
  };
};
xkb_compatibility "mac" {
  virtual_modifiers NumLock, Alt, Super, LevelThree;
  interpret.useModMapMods = AnyLevel;
  interpret.repeat = False;
  interpret ISO_Level3_Shift + AnyOf(all) {
    virtualModifier = LevelThree;
    useModMapMods = level1;
    action = SetMods(modifiers = LevelThree, clearLocks);
  };
  interpret Alt_L + AnyOf(all) { virtualModifier = Alt; action = SetMods(modifiers = modMapMods, clearLocks); };
  interpret Super_L + AnyOf(all) { virtualModifier = Super; action = SetMods(modifiers = modMapMods, clearLocks); };
  interpret Num_Lock + AnyOf(all) { virtualModifier = NumLock; action = LockMods(modifiers = NumLock); };
  interpret Caps_Lock + AnyOfOrNone(all) { action = LockMods(modifiers = Lock); };
  interpret Any + Exactly(Lock) { action = LockMods(modifiers = Lock); };
  interpret Any + AnyOf(all) { action = SetMods(modifiers = modMapMods, clearLocks); };
  indicator "Caps Lock" { whichModState = locked; modifiers = Lock; };
  indicator "Num Lock" { whichModState = locked; modifiers = NumLock; };
};
"#;

const MODIFIERS: &str = "
  modifier_map Shift { <K42>, <K54> };
  modifier_map Lock { <K58> };
  modifier_map Control { <K29>, <K97> };
  modifier_map Mod1 { <K56> };
  modifier_map Mod2 { <K69> };
  modifier_map Mod4 { <K125>, <K126> };
  modifier_map Mod5 { <K100> };
};
};
";

pub fn layout(keyboard: &Keyboard) -> String {
    let (mut codes, mut symbols) = (String::new(), String::new());
    let mut is_there = [false; LAST as usize + 1];
    // Each key once: what the Mac says goes first.
    let mut is_new = |code: u32| {
        let there = is_there.get_mut(code as usize);
        there.is_some_and(|there| !std::mem::replace(there, true))
    };
    let writes = |key: &&Key| key.signs.iter().any(Option::is_some) && !is_modifier(key.code);
    for key in keyboard.keys.iter().filter(writes) {
        if is_new(key.code) {
            let signs = key.signs.map(name).join(", ");
            let kind = if key.caps { "LETTER" } else { "SIGN" };
            define(&mut codes, key.code);
            writeln!(
                symbols,
                "  key <K{}> {{ type = \"{kind}\", [ {signs} ] }};",
                key.code
            )
            .expect("a string takes all");
        }
    }
    for (code, does) in SAME {
        if is_new(code) {
            define(&mut codes, code);
            writeln!(symbols, "  key <K{code}> {{ [ {does} ] }};").expect("a string takes all");
        }
    }
    format!(
        "xkb_keymap {{\nxkb_keycodes \"mac\" {{\n  minimum = 8;\n  maximum = 255;\n{codes}  \
         indicator 1 = \"Caps Lock\";\n  indicator 2 = \"Num Lock\";\n}};{TYPES}xkb_symbols \"mac\" \
         {{\n  name[group1] = \"Mac\";\n{symbols}{MODIFIERS}"
    )
}

fn is_modifier(code: u32) -> bool {
    matches!(code, 29 | 42 | 54 | 56 | 58 | 69 | 97 | 100 | 125 | 126)
}

fn define(codes: &mut String, code: u32) {
    writeln!(codes, "  <K{code}> = {};", code + FIRST).expect("a string takes all");
}

/// As xkb calls it.
fn name(sign: Option<Sign>) -> String {
    let dead = |sign| {
        Some(match sign {
            '´' | '\u{301}' => "dead_acute",
            '`' | '\u{300}' => "dead_grave",
            '^' | 'ˆ' | '\u{302}' => "dead_circumflex",
            '~' | '˜' | '\u{303}' => "dead_tilde",
            '¨' | '\u{308}' => "dead_diaeresis",
            '¸' | '\u{327}' => "dead_cedilla",
            '˚' | '°' | '\u{30a}' => "dead_abovering",
            'ˇ' | '\u{30c}' => "dead_caron",
            '˘' | '\u{306}' => "dead_breve",
            '˙' | '\u{307}' => "dead_abovedot",
            '˝' | '\u{30b}' => "dead_doubleacute",
            '˛' | '\u{328}' => "dead_ogonek",
            '¯' | 'ˉ' | '\u{304}' => "dead_macron",
            _ => return None,
        })
    };
    let writes = |sign: char| {
        if sign.is_control() {
            "NoSymbol".to_owned()
        } else {
            format!("U{:04X}", u32::from(sign))
        }
    };
    match sign {
        None => "NoSymbol".to_owned(),
        Some(Sign::Writes(sign)) => writes(sign),
        // One that Linux has no dead key for writes itself.
        Some(Sign::Dead(sign)) => dead(sign).map_or_else(|| writes(sign), str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use hidecore_desktop::{Key, Keyboard, Sign};
    use smithay::input::keyboard::xkb;

    use super::*;

    #[test]
    fn a_layout_of_a_mac_writes_what_the_mac_says() {
        let key = |code, signs: [Option<Sign>; 4], caps| Key { code, signs, caps };
        let writes = |sign| Some(Sign::Writes(sign));
        let keyboard = Keyboard {
            keys: vec![
                key(
                    30,
                    [writes('a'), writes('A'), writes('å'), writes('Å')],
                    true,
                ),
                key(2, [writes('1'), writes('!'), None, writes('⁄')], false),
                key(
                    18,
                    [writes('e'), writes('E'), Some(Sign::Dead('´')), None],
                    true,
                ),
                // One that comes twice, one that is no key, one that writes nothing.
                key(30, [writes('x'), None, None, None], false),
                key(4000, [writes('y'), None, None, None], false),
                key(31, [writes('\u{8}'), None, None, None], false),
                // Shift stays Shift, whatever is said.
                key(42, [writes('z'), None, None, None], false),
            ],
            delay: 400,
            rate: 30,
        };
        for keyboard in [&keyboard, &Keyboard::default()] {
            let context = xkb::Context::new(xkb::CONTEXT_NO_DEFAULT_INCLUDES);
            let text = layout(keyboard);
            let format = xkb::KEYMAP_FORMAT_TEXT_V1;
            let map = xkb::Keymap::new_from_string(&context, text, format, 0).expect("a layout");
            let mut state = xkb::State::new(&map);
            let mut with = |held: &[u32], code: u32| {
                for held in held {
                    state.update_key((held + FIRST).into(), xkb::KeyDirection::Down);
                }
                let said = xkb::keysym_get_name(state.key_get_one_sym((code + FIRST).into()));
                for held in held {
                    state.update_key((held + FIRST).into(), xkb::KeyDirection::Up);
                }
                said
            };
            assert_eq!(with(&[], 28), "Return");
            assert_eq!(with(&[42], 15), "ISO_Left_Tab");
            assert_eq!(with(&[], 125), "Super_L");
            if keyboard.keys.is_empty() {
                continue;
            }
            let (shift, option, caps) = (42, 100, 58);
            assert_eq!([with(&[], 30), with(&[shift], 30)], ["a", "A"]);
            assert_eq!(
                [with(&[option], 30), with(&[shift, option], 30)],
                ["aring", "Aring"]
            );
            assert_eq!([with(&[], 2), with(&[shift], 2)], ["1", "exclam"]);
            assert_eq!(with(&[option], 18), "dead_acute");
            // It stays after the key is up, for letters alone.
            assert_eq!([with(&[caps], 30), with(&[], 30)], ["A", "A"]);
            assert_eq!([with(&[], 2), with(&[option], 30)], ["1", "Aring"]);
            assert!(map.key_repeats((30 + FIRST).into()) && !map.key_repeats((42 + FIRST).into()));
        }
    }
}
