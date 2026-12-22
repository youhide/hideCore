//! What the app itself remembers between runs, in `app.json` in hideCore's
//! folder.

use std::path::{Path, PathBuf};

use gpui::{App, AppContext, Global, Task};
use hidecore_core::paths::Paths;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Remembered {
    pub sidebar: bool,
    /// Whether the welcome has been shown.
    pub welcomed: bool,
}

impl Default for Remembered {
    fn default() -> Self {
        Self {
            sidebar: true,
            welcomed: false,
        }
    }
}

struct State {
    remembered: Remembered,
    saving: Option<Task<()>>,
}

impl Global for State {}

fn file() -> Option<PathBuf> {
    Some(Paths::current()?.data_dir.join("app.json"))
}

pub fn init(cx: &mut App) {
    let remembered = file().map_or_else(Remembered::default, |file| Remembered::read(&file));
    cx.set_global(State {
        remembered,
        saving: None,
    });
}

impl Remembered {
    pub fn get(cx: &App) -> &Self {
        &cx.global::<State>().remembered
    }

    /// Changes it, here and in the file.
    pub fn change(cx: &mut App, change: impl FnOnce(&mut Self)) {
        let state = cx.global_mut::<State>();
        change(&mut state.remembered);
        let remembered = state.remembered.clone();
        // One after the other, so that the last one stays.
        let before = state.saving.take();
        let Some(file) = file() else { return };
        let saving = cx.background_spawn(async move {
            if let Some(before) = before {
                before.await;
            }
            if let Err(error) = remembered.write(&file) {
                log::warn!("could not write {}: {error}", file.display());
            }
        });
        cx.global_mut::<State>().saving = Some(saving);
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_remembered_survives_a_run() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("new").join("app.json");
        assert_eq!(Remembered::read(&file), Remembered::default());
        let hidden = Remembered {
            sidebar: false,
            welcomed: true,
        };
        hidden.write(&file).unwrap();
        assert_eq!(Remembered::read(&file), hidden);
        // From before there was a welcome.
        std::fs::write(&file, r#"{"sidebar":false}"#).unwrap();
        assert!(!Remembered::read(&file).welcomed);
        std::fs::write(&file, "{").unwrap();
        assert_eq!(Remembered::read(&file), Remembered::default());
    }
}
