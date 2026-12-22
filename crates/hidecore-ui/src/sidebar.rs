//! Whether the sidebar shows: as the user left it, also in the last run, and
//! out of the way while the window is narrow.

use gpui::App;

use crate::remembered::Remembered;

/// Below this width of the window, the sidebar makes room for the rest.
const NARROW: f32 = 960.;

pub struct Sidebar {
    wanted: bool,
    narrow: bool,
    /// Asked for in a narrow window, until it is wide again.
    over: bool,
}

impl Sidebar {
    pub fn remembered(cx: &App) -> Self {
        Self {
            wanted: Remembered::get(cx).sidebar,
            narrow: false,
            over: false,
        }
    }

    pub fn shows(&self) -> bool {
        if self.narrow { self.over } else { self.wanted }
    }

    /// Whether it is over the section, where a narrow window has no room
    /// beside it.
    pub fn floats(&self) -> bool {
        self.narrow && self.over
    }

    /// Puts a floating one away.
    pub fn dismiss(&mut self) {
        self.over = false;
    }

    /// The window is this wide now. Whether that changed anything.
    pub fn fit(&mut self, width: f32) -> bool {
        let before = self.shows();
        let narrow = width < NARROW;
        if narrow != self.narrow {
            self.narrow = narrow;
            self.over = false;
        }
        self.shows() != before
    }

    pub fn toggle(&mut self, cx: &mut App) {
        if self.narrow {
            self.over = !self.over;
            return;
        }
        self.wanted = !self.wanted;
        Remembered::change(cx, |remembered| remembered.sidebar = self.wanted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sidebar(wanted: bool) -> Sidebar {
        Sidebar {
            wanted,
            narrow: false,
            over: false,
        }
    }

    #[test]
    fn a_narrow_window_hides_it_and_a_wide_one_brings_it_back() {
        let mut shown = sidebar(true);
        assert!(!shown.fit(1080.));
        assert!(shown.fit(800.));
        assert!(!shown.shows());
        assert!(shown.fit(1080.));
        assert!(shown.shows());

        let mut hidden = sidebar(false);
        assert!(!hidden.fit(800.));
        assert!(!hidden.fit(1080.));
        assert!(!hidden.shows());
    }
}
