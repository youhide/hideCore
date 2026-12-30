//! What the app itself remembers between runs, in `app.json` in hideCore's
//! folder.

use std::path::{Path, PathBuf};

use gpui::{App, AppContext, Global, Task};
use hidecore_core::paths::Paths;
use serde::{Deserialize, Serialize};

use crate::placement::Placement;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Remembered {
    pub sidebar: bool,
    /// How wide it is, and an open item's share of the rest, once they were dragged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidebar_width: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pane: Option<f32>,
    /// Whether the welcome has been shown.
    pub welcomed: bool,
    /// What it showed, by the title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// Where the window was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<Placement>,
    /// The other computers whose Docker the sidebar offers, by the names of their contexts.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub engines: Vec<String>,
    /// The new version that the user was last notified of.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub told_version: Option<String>,
}

impl Default for Remembered {
    fn default() -> Self {
        Self {
            sidebar: true,
            sidebar_width: None,
            pane: None,
            welcomed: false,
            section: None,
            window: None,
            engines: Vec::new(),
            told_version: None,
        }
    }
}

struct State {
    remembered: Remembered,
    /// Where it is written: nowhere in a test.
    file: Option<PathBuf>,
    saving: Option<Task<()>>,
}

impl Global for State {}

fn file() -> Option<PathBuf> {
    Some(Paths::current()?.data_dir.join("app.json"))
}

pub fn init(cx: &mut App) {
    let file = file();
    let remembered = file.as_deref().map(Remembered::read);
    cx.set_global(State {
        remembered: remembered.unwrap_or_default(),
        file,
        saving: None,
    });
}

impl Remembered {
    pub fn get(cx: &App) -> &Self {
        &cx.global::<State>().remembered
    }

    /// The defaults, and no file: a test must not write in the user's.
    #[cfg(test)]
    pub fn for_a_test(cx: &mut App) {
        cx.set_global(State {
            remembered: Self::default(),
            file: None,
            saving: None,
        });
    }

    /// Changes it, here and in the file.
    pub fn change(cx: &mut App, change: impl FnOnce(&mut Self)) {
        let state = cx.global_mut::<State>();
        change(&mut state.remembered);
        let remembered = state.remembered.clone();
        // One after the other, so that the last one stays.
        let before = state.saving.take();
        let Some(file) = state.file.clone() else {
            return;
        };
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

    /// Ends once everything is written: for when the app quits.
    pub fn saved(cx: &mut App) -> impl Future<Output = ()> + use<> {
        let saving = cx.global_mut::<State>().saving.take();
        async move {
            if let Some(saving) = saving {
                saving.await;
            }
        }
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
            sidebar_width: Some(240.),
            pane: Some(0.5),
            welcomed: true,
            section: Some("Images".into()),
            window: Some(Placement {
                x: 40.,
                y: 60.5,
                width: 900.,
                height: 600.,
                maximized: false,
                display: None,
            }),
            engines: vec!["nas".into()],
            told_version: Some("1.2.3".into()),
        };
        hidden.write(&file).unwrap();
        assert_eq!(Remembered::read(&file), hidden);
        // From before there was a welcome.
        std::fs::write(&file, r#"{"sidebar":false}"#).unwrap();
        let before = Remembered::read(&file);
        assert!(!before.welcomed && before.window.is_none());
        std::fs::write(&file, "{").unwrap();
        assert_eq!(Remembered::read(&file), Remembered::default());
    }
}
