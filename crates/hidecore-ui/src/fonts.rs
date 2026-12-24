//! Fonts for a Linux computer without any of those that the app is drawn with.
//!
//! GPUI ends the program when it finds neither the font it was asked for nor one of those it
//! tries instead, and that list is its own. What is missing is lent from the program: DejaVu,
//! cut down by `scripts/subset-fonts.sh`. A computer with fonts of its own never sees it.

use std::borrow::Cow;

use gpui::App;

use crate::MONOSPACE;

/// What GPUI tries, in its order, under the names that it looks for. One is enough.
const INTERFACE: [&str; 10] = [
    "Lilex",
    "IBM Plex Sans",
    "Helvetica",
    "Segoe UI",
    "Ubuntu",
    "Adwaita Sans",
    "Cantarell",
    "Noto Sans",
    "DejaVu Sans",
    "Arial",
];

const SANS: [&[u8]; 2] = [
    include_bytes!("../../../assets/fonts/DejaVuSans.ttf"),
    include_bytes!("../../../assets/fonts/DejaVuSans-Bold.ttf"),
];
const MONO: [&[u8]; 2] = [
    include_bytes!("../../../assets/fonts/DejaVuSansMono.ttf"),
    include_bytes!("../../../assets/fonts/DejaVuSansMono-Bold.ttf"),
];

/// Lends what is missing. Before the first window, which cannot open without.
pub fn lend(cx: &App) {
    let fonts = missing(&cx.text_system().all_font_names());
    if fonts.is_empty() {
        return;
    }
    log::info!("hideCore uses {} fonts of its own", fonts.len());
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        log::error!("cannot read hideCore's own fonts: {error}");
    }
}

fn missing(installed: &[String]) -> Vec<Cow<'static, [u8]>> {
    let has = |family: &str| installed.iter().any(|name| name == family);
    let sans = (!INTERFACE.into_iter().any(has)).then_some(SANS);
    let mono = (!has(MONOSPACE)).then_some(MONO);
    let files = sans.into_iter().chain(mono).flatten();
    files.map(Cow::Borrowed).collect()
}

#[cfg(test)]
mod tests {
    use ttf_parser::{Face, name_id};

    use super::*;

    #[test]
    fn only_what_the_computer_lacks_is_lent() {
        let lent = |installed: &[&str]| {
            let installed: Vec<_> = installed.iter().map(|name| (*name).to_owned()).collect();
            missing(&installed)
        };
        let all: Vec<_> = SANS.into_iter().chain(MONO).map(Cow::Borrowed).collect();
        assert_eq!(lent(&[]), all);
        // GPUI does not look for it.
        assert_eq!(lent(&["Open Sans"]), all);
        assert_eq!(lent(&["Cantarell"]), MONO.map(Cow::Borrowed));
        assert_eq!(lent(&[MONOSPACE]), SANS.map(Cow::Borrowed));
        assert!(lent(&["Noto Sans", MONOSPACE]).is_empty());
    }

    /// By the names they are found, and the letters are what they are for.
    #[test]
    fn the_fonts_have_the_names_and_the_letters_that_the_app_asks_for() {
        let letters = "ÁÂÃÀÉÊÍÓÔÕÚÜÇáâãàéêíóôõúüçñäµ“”‘’–—…•·´−→←↑↓⌘⌫";
        for (family, files) in [("DejaVu Sans", SANS), (MONOSPACE, MONO)] {
            for (file, bold) in files.into_iter().zip([false, true]) {
                let face = Face::parse(file, 0).expect("a font");
                let mut names = face.names().into_iter();
                assert!(names.any(|name| {
                    name.name_id == name_id::FAMILY && name.to_string().as_deref() == Some(family)
                }));
                assert_eq!(face.is_bold(), bold);
                for letter in (' '..='~').chain(letters.chars()) {
                    let there = face.glyph_index(letter).is_some();
                    assert!(there, "{family} has no {letter}");
                }
            }
        }
    }
}
