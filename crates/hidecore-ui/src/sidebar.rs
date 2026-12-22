//! Whether the sidebar shows: as the user left it, also in the last run, and
//! out of the way while the window is narrow.

use std::path::{Path, PathBuf};

use gpui::{App, AppContext, Task};
use hidecore_core::paths::Paths;
use serde::{Deserialize, Serialize};

/// Below this width of the window, the sidebar makes room for the rest.
const NARROW: f32 = 960.;

/// What the app remembers between runs.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Remembered {
    sidebar: bool,
}

impl Default for Remembered {
    fn default() -> Self {
        Self { sidebar: true }
    }
}

impl Remembered {
    /// The defaults for a file that is missing or makes no sense.
    fn read(file: &Path) -> Self {
        std::fs::read(file)
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default()
    }

    fn write(&self, file: &Path) -> std::io::Result<()> {
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(file, serde_json::to_vec(self)?)
    }
}

fn file() -> Option<PathBuf> {
    Some(Paths::current()?.data_dir.join("app.json"))
}

pub struct Sidebar {
    wanted: bool,
    narrow: bool,
    /// Asked for in a narrow window, until it is wide again.
    over: bool,
    saving: Option<Task<()>>,
}

impl Sidebar {
    pub fn remembered() -> Self {
        let remembered = file().map_or_else(Remembered::default, |file| Remembered::read(&file));
        Self {
            wanted: remembered.sidebar,
            narrow: false,
            over: false,
            saving: None,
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

    pub fn toggle(&mut self, cx: &App) {
        if self.narrow {
            self.over = !self.over;
            return;
        }
        self.wanted = !self.wanted;
        let Some(file) = file() else { return };
        let remembered = Remembered {
            sidebar: self.wanted,
        };
        // One after the other, so that the last one stays.
        let before = self.saving.take();
        self.saving = Some(cx.background_spawn(async move {
            if let Some(before) = before {
                before.await;
            }
            if let Err(error) = remembered.write(&file) {
                log::warn!("could not write {}: {error}", file.display());
            }
        }));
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
            saving: None,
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

    #[test]
    fn what_is_remembered_survives_a_run() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("new").join("app.json");
        assert_eq!(Remembered::read(&file), Remembered::default());
        let hidden = Remembered { sidebar: false };
        hidden.write(&file).unwrap();
        assert_eq!(Remembered::read(&file), hidden);
        std::fs::write(&file, "{").unwrap();
        assert_eq!(Remembered::read(&file), Remembered::default());
    }
}
