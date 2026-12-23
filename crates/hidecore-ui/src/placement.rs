//! Where the window opens: where it was, as in hideTerm and hideGit, but always wholly
//! on screen, say after a display was unplugged or its resolution went down.

use gpui::{App, Bounds, DisplayId, Pixels, Window, WindowBounds, point, px, size};
use serde::{Deserialize, Serialize};

/// A window's place: its bounds on a display, which GPUI measures from that
/// display's top left corner.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
    /// The display's UUID, where the system has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
}

impl Placement {
    /// Where `window` is now. A full-screen window keeps the place it
    /// returns to.
    pub fn of(window: &Window, cx: &App) -> Self {
        let (mut bounds, maximized) = match window.window_bounds() {
            WindowBounds::Windowed(bounds) | WindowBounds::Fullscreen(bounds) => (bounds, false),
            WindowBounds::Maximized(bounds) => (bounds, true),
        };
        // A window opens with the size of its content; on macOS the bounds
        // count a system title bar too, and each new window grew by one.
        if !maximized && !window.is_fullscreen() {
            bounds.size = window.viewport_size();
        }
        Self {
            x: bounds.origin.x.as_f32(),
            y: bounds.origin.y.as_f32(),
            width: bounds.size.width.as_f32(),
            height: bounds.size.height.as_f32(),
            maximized,
            display: window
                .display(cx)
                .and_then(|display| display.uuid().ok())
                .map(|uuid| uuid.to_string()),
        }
    }

    /// The bounds and display to open a window at, moved onto its display
    /// if it is not wholly on it any more; `None` with no display at all.
    pub fn to_window(&self, cx: &App) -> Option<(WindowBounds, Option<DisplayId>)> {
        let displays = cx.displays();
        let display = self
            .display
            .as_ref()
            .and_then(|uuid| {
                displays.iter().find(|display| {
                    display
                        .uuid()
                        .is_ok_and(|candidate| candidate.to_string() == *uuid)
                })
            })
            .cloned()
            .or_else(|| cx.primary_display())?;
        let bounds = Bounds::new(
            point(px(self.x), px(self.y)),
            size(px(self.width), px(self.height)),
        );
        // The display's usable area, without the menu bar and the Dock,
        // measured like `bounds` from the display's top left corner.
        let whole = display.bounds();
        let mut area = display.visible_bounds();
        area.origin -= whole.origin;
        let bounds = inside(bounds, area);
        let bounds = if self.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        };
        Some((bounds, Some(display.id())))
    }
}

/// `bounds` moved, and shrunk where it is larger, to lie wholly inside
/// `area`. Works in either direction of the y axis.
fn inside(bounds: Bounds<Pixels>, area: Bounds<Pixels>) -> Bounds<Pixels> {
    let width = bounds.size.width.min(area.size.width);
    let height = bounds.size.height.min(area.size.height);
    let x = bounds
        .origin
        .x
        .max(area.origin.x)
        .min(area.origin.x + area.size.width - width);
    let y = bounds
        .origin
        .y
        .max(area.origin.y)
        .min(area.origin.y + area.size.height - height);
    Bounds::new(point(x, y), size(width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }

    /// A 1440 by 900 display with a 25 pixel menu bar.
    fn area() -> Bounds<Pixels> {
        bounds(0., 25., 1440., 875.)
    }

    #[test]
    fn a_window_on_screen_stays_where_it_was() {
        let place = bounds(300., 120., 900., 600.);
        assert_eq!(inside(place, area()), place);
    }

    #[test]
    fn a_window_partly_off_screen_comes_back_on() {
        assert_eq!(
            inside(bounds(-700., 500., 900., 600.), area()),
            bounds(0., 300., 900., 600.)
        );
        assert_eq!(
            inside(bounds(1000., 10., 900., 600.), area()),
            bounds(540., 25., 900., 600.)
        );
    }

    #[test]
    fn a_window_off_screen_comes_back_on() {
        assert_eq!(
            inside(bounds(2600., 1200., 900., 600.), area()),
            bounds(540., 300., 900., 600.)
        );
    }

    #[test]
    fn a_window_larger_than_the_display_shrinks_to_it() {
        assert_eq!(
            inside(bounds(-100., 0., 3000., 2000.), area()),
            bounds(0., 25., 1440., 875.)
        );
    }

    #[test]
    fn the_saved_form_round_trips() {
        let placement = Placement {
            x: 10.,
            y: 20.,
            width: 800.,
            height: 500.,
            maximized: false,
            display: Some("4C4C4544-0000-0000-0000-000000000000".into()),
        };
        let text = serde_json::to_string(&placement).unwrap();
        assert_eq!(serde_json::from_str::<Placement>(&text).unwrap(), placement);
    }
}
