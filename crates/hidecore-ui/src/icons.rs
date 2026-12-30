//! hideCore's own icons: small one-color drawings, tinted with the text
//! color where they are used, the same on every system. No emoji or icon
//! font, which each system draws its own way, or not at all.

use std::borrow::Cow;

use gpui::{AssetSource, Pixels, SharedString, Svg, prelude::*, svg};

macro_rules! icons {
    ($($variant:ident => $file:literal,)*) => {
        /// An icon, drawn from `assets/ui-icons`.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Icon {
            $($variant,)*
        }

        impl Icon {
            const ALL: &[Icon] = &[$(Icon::$variant,)*];

            fn path(self) -> &'static str {
                match self {
                    $(Icon::$variant => concat!("icons/", $file, ".svg"),)*
                }
            }

            fn bytes(self) -> &'static [u8] {
                match self {
                    $(Icon::$variant => include_bytes!(concat!(
                        "../../../assets/ui-icons/", $file, ".svg"
                    )),)*
                }
            }
        }
    };
}

icons! {
    Activity => "activity",
    Build => "build",
    Images => "images",
    Network => "network",
    Projects => "projects",
    Volume => "database",
    ArrowDown => "arrow-down",
    ArrowUp => "arrow-up",
    Back => "back",
    Bell => "bell",
    CaptionClose => "caption-close",
    CaptionMaximize => "caption-maximize",
    CaptionMinimize => "caption-minimize",
    CaptionRestore => "caption-restore",
    Check => "check",
    ChevronRight => "chevron-right",
    Close => "close",
    Container => "container",
    Copy => "copy",
    Device => "device",
    File => "file",
    Edit => "edit",
    Folder => "folder",
    Heart => "heart",
    Laptop => "laptop",
    Link => "link",
    Machine => "machine",
    Minus => "minus",
    Pause => "pause",
    Play => "play",
    Pod => "pod",
    Processor => "processor",
    Service => "service",
    Plus => "plus",
    Reset => "reset",
    Restart => "restart",
    Screen => "screen",
    Search => "search",
    Settings => "settings",
    Sidebar => "sidebar",
    Spinner => "spinner",
    Stop => "stop",
    Terminal => "terminal",
    Trash => "trash",
}

/// The icon, `size` square, in `color`. An icon does not take its
/// parent's text color; for a hover color, use `group_hover` on it.
pub fn icon(icon: Icon, size: Pixels, color: gpui::Hsla) -> Svg {
    svg()
        .path(icon.path())
        .size(size)
        .flex_none()
        .text_color(color)
}

/// Serves the icons to GPUI, which draws `svg()` elements from an asset
/// source.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(Icon::ALL
            .iter()
            .find(|icon| icon.path() == path)
            .map(|icon| Cow::Borrowed(icon.bytes())))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Icon::ALL
            .iter()
            .map(|icon| icon.path())
            .filter(|icon| icon.starts_with(path))
            .map(SharedString::from)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_an_svg_and_loads() {
        for icon in Icon::ALL {
            let bytes = Assets.load(icon.path()).unwrap().expect("found");
            let text = std::str::from_utf8(&bytes).expect("text");
            assert!(text.starts_with("<svg"), "{icon:?}");
        }
        assert_eq!(Assets.list("icons/").unwrap().len(), Icon::ALL.len());
    }
}
