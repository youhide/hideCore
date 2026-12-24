//! hideCore's colors: hideTerm's default themes, Dracula in the dark and
//! Alucard in the light, and the interface derived from them (ADR 0002).
//! Views take [`Colors`]; no other module names a color.

use gpui::{App, Global, Hsla, Rgba, Window, WindowAppearance};
use hidecore_core::config::{Appearance, Config};
use hidecore_core::paths::Paths;

use crate::shown;

/// A 24-bit color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rgb {
    r: u8,
    g: u8,
    b: u8,
}

impl Rgb {
    const WHITE: Self = Self::from_hex(0xffffff);
    const BLACK: Self = Self::from_hex(0x000000);

    const fn from_hex(hex: u32) -> Self {
        Self {
            r: (hex >> 16) as u8,
            g: (hex >> 8) as u8,
            b: hex as u8,
        }
    }

    /// The color `amount` of the way from this one to `other` (0 to 1).
    fn mix(self, other: Self, amount: f32) -> Self {
        let channel =
            |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * amount).round() as u8;
        Self {
            r: channel(self.r, other.r),
            g: channel(self.g, other.g),
            b: channel(self.b, other.b),
        }
    }

    /// The relative luminance the Web Content Accessibility Guidelines
    /// define, in linear light.
    fn luminance(self) -> f32 {
        let linear = |channel: u8| {
            let c = f32::from(channel) / 255.;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(self.r) + 0.7152 * linear(self.g) + 0.0722 * linear(self.b)
    }

    /// How well this color stands out against `other`: from 1 (the same)
    /// to 21 (black on white).
    fn contrast(self, other: Self) -> f32 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Black or white, whichever reads better on this color.
    fn ink(self) -> Self {
        if Self::WHITE.contrast(self) >= Self::BLACK.contrast(self) {
            Self::WHITE
        } else {
            Self::BLACK
        }
    }

    /// This color, or the nearest one toward black or white that stands out
    /// against `background` by `ratio`. The guidelines ask 3 of icons and
    /// 4.5 of text.
    fn readable_on(self, background: Self, ratio: f32) -> Self {
        let toward = background.ink();
        (0..=20)
            .map(|step| self.mix(toward, step as f32 / 20.))
            .find(|color| color.contrast(background) >= ratio)
            .unwrap_or(toward)
    }

    fn hsla(self) -> Hsla {
        let channel = |value: u8| f32::from(value) / 255.;
        Rgba {
            r: channel(self.r),
            g: channel(self.g),
            b: channel(self.b),
            a: 1.,
        }
        .into()
    }
}

/// What a theme gives: its two base colors, and the terminal palette's red,
/// green, yellow and accent (colors 1 to 4), and cyan (6).
struct Theme {
    background: u32,
    foreground: u32,
    red: u32,
    green: u32,
    yellow: u32,
    accent: u32,
    cyan: u32,
}

const DRACULA: Theme = Theme {
    background: 0x282a36,
    foreground: 0xf8f8f2,
    red: 0xff5555,
    green: 0x50fa7b,
    yellow: 0xf1fa8c,
    accent: 0xbd93f9,
    cyan: 0x8be9fd,
};

const ALUCARD: Theme = Theme {
    background: 0xfffbeb,
    foreground: 0x1f1f1f,
    red: 0xcb3a2a,
    green: 0x14710a,
    yellow: 0x846e15,
    accent: 0x644ac9,
    cyan: 0x036a96,
};

/// The colors of the interface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    pub window: Hsla,
    pub sidebar: Hsla,
    pub card: Hsla,
    pub hover: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    /// Captions and placeholders: never the only place something is said.
    pub faint: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
    /// Something went well, or runs.
    pub good: Hsla,
    /// Something is on its way, or on hold.
    pub waiting: Hsla,
    pub bad: Hsla,
    /// The name of another computer, and nothing else: what it is with is not here.
    pub far: Hsla,
}

impl Global for Colors {}

/// What the configuration file says of the colors.
struct Chosen(Appearance);

impl Global for Chosen {}

/// Reads it before there is a window, which would open in the wrong colors first.
pub fn init(cx: &mut App) {
    let config = Paths::current().and_then(|paths| Config::load(&paths).ok());
    cx.set_global(Chosen(config.unwrap_or_default().app.theme));
}

/// Has every window take the colors of `theme`.
pub fn choose(theme: Appearance, cx: &mut App) {
    if cx.global::<Chosen>().0 == theme {
        return;
    }
    cx.set_global(Chosen(theme));
    shown::in_window(cx, |window, cx| {
        cx.set_global(Colors::chosen(window, cx));
        cx.refresh_windows();
    });
}

impl Colors {
    /// The colors in use. The window sets them, and sets them again when the
    /// system's appearance changes.
    pub fn get(cx: &App) -> Self {
        *cx.global()
    }

    /// The colors for a window: as the user chose, and otherwise as the system is.
    pub fn chosen(window: &Window, cx: &App) -> Self {
        let system = window.appearance();
        Self::of(match cx.global::<Chosen>().0 {
            Appearance::System => system,
            Appearance::Dark => WindowAppearance::Dark,
            Appearance::Light => WindowAppearance::Light,
        })
    }

    /// The colors for the system's appearance.
    pub fn of(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::new(&DRACULA),
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::new(&ALUCARD),
        }
    }

    fn new(theme: &Theme) -> Self {
        let background = Rgb::from_hex(theme.background);
        let foreground = Rgb::from_hex(theme.foreground);
        let shade = |ratio: f32| background.mix(foreground, ratio);
        let accent = Rgb::from_hex(theme.accent).readable_on(background, 3.);
        // What text can sit on, from the furthest to the nearest to it.
        let hover = shade(0.11);
        let state = |color: u32| Rgb::from_hex(color).readable_on(hover, 4.5).hsla();
        Self {
            window: background.hsla(),
            sidebar: shade(0.045).hsla(),
            card: shade(0.06).hsla(),
            hover: hover.hsla(),
            border: shade(0.16).hsla(),
            text: foreground.hsla(),
            muted: shade(0.62).readable_on(hover, 4.5).hsla(),
            faint: shade(0.38).hsla(),
            accent: accent.hsla(),
            on_accent: accent.ink().hsla(),
            good: state(theme.green),
            waiting: state(theme.yellow),
            bad: state(theme.red),
            far: state(theme.cyan),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn a_chosen_theme_shows_at_once_and_the_system_s_comes_back(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| cx.set_global(Chosen(Appearance::System)));
        let cx = cx.add_empty_window();
        let system = cx.update(|window, cx| {
            cx.set_global(Colors::chosen(window, cx));
            shown::set(window, cx);
            window.appearance()
        });
        let after = |theme: Appearance, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| choose(theme, cx));
            cx.run_until_parked();
            cx.update(|_, cx| Colors::get(cx))
        };
        for (theme, shown) in [
            (Appearance::Light, WindowAppearance::Light),
            (Appearance::Dark, WindowAppearance::Dark),
            (Appearance::System, system),
        ] {
            assert_eq!(after(theme, cx), Colors::of(shown), "{theme:?}");
        }
    }

    #[test]
    fn follows_the_system() {
        let dark = Colors::of(WindowAppearance::Dark);
        assert_eq!(dark, Colors::of(WindowAppearance::VibrantDark));
        assert_eq!(dark.window, Rgb::from_hex(0x282a36).hsla());
        let light = Colors::of(WindowAppearance::Light);
        assert_eq!(light.window, Rgb::from_hex(0xfffbeb).hsla());
    }

    #[test]
    fn the_accent_keeps_its_color_where_it_reads() {
        for theme in [DRACULA, ALUCARD] {
            let (accent, background) =
                (Rgb::from_hex(theme.accent), Rgb::from_hex(theme.background));
            assert_eq!(accent.readable_on(background, 3.), accent);
            assert!(accent.ink().contrast(accent) >= 4.5);
        }
    }

    #[test]
    fn a_color_too_close_to_the_background_moves_away() {
        let gray = Rgb::from_hex(0x2c2e3a);
        let background = Rgb::from_hex(0x282a36);
        assert!(gray.contrast(background) < 1.2);
        assert!(gray.readable_on(background, 4.5).contrast(background) >= 4.5);
    }
}
