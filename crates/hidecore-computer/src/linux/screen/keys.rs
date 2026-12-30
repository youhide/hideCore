//! Keys as QEMU numbers them: by what a keyboard of a PC sent for them, which Linux took over for
//! the first 88. Those that came later have a prefix there, which is the highest bit here.

/// By the number that Linux has for a key. `None`: QEMU has none for it.
pub fn number(linux: u32) -> Option<u32> {
    let number = match linux {
        1..=83 | 86..=88 => linux,
        // Those of Japanese keyboards, and of Brazilian ones.
        85 => 0x76,
        89 => 0x73,
        90 => 0x78,
        91 => 0x77,
        92 => 0x79,
        93 => 0x70,
        94 => 0x7b,
        121 => 0x7e,
        124 => 0x7d,
        // Of the numbers' block, and to the right of the space bar.
        96 => 0x9c,
        97 => 0x9d,
        98 => 0xb5,
        99 => 0x54,
        100 => 0xb8,
        117 => 0x59,
        // Around the arrows.
        102 => 0xc7,
        103 => 0xc8,
        104 => 0xc9,
        105 => 0xcb,
        106 => 0xcd,
        107 => 0xcf,
        108 => 0xd0,
        109 => 0xd1,
        110 => 0xd2,
        111 => 0xd3,
        119 => 0xc6,
        // Super, on both sides, and the menu.
        125 => 0xdb,
        126 => 0xdc,
        127 => 0xdd,
        // Sound.
        113 => 0xa0,
        114 => 0xae,
        115 => 0xb0,
        163 => 0x99,
        164 => 0xa2,
        165 => 0x90,
        166 => 0xa4,
        _ => return None,
    };
    Some(number)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_has_a_number_of_its_own() {
        let mut all: Vec<_> = (0..300).filter_map(number).collect();
        let count = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), count);
        assert_eq!(
            (number(30), number(125), number(0)),
            (Some(30), Some(0xdb), None)
        );
    }
}
