//! One app for a user: opened again on Linux or Windows, hideCore shows the window of the
//! one that runs, which may be away in the tray. A program is started anew there each time.
//! How the next finds the first is in `system`.

#[cfg_attr(target_os = "linux", path = "instance/linux.rs")]
#[cfg_attr(windows, path = "instance/windows.rs")]
mod system;

use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::App;

use crate::menu_bar;

pub use system::find;
#[cfg(target_os = "linux")]
pub use system::leave;

/// How long one may take that does not answer.
const PATIENCE: Duration = Duration::from_secs(10);

enum Asked {
    Open,
    /// For one of another version, as after an update.
    Leave,
}

impl Asked {
    /// What one of `version` wants that finds this one here.
    fn by(version: &str) -> Self {
        if version == env!("CARGO_PKG_VERSION") {
            Self::Open
        } else {
            Self::Leave
        }
    }
}

/// The app of this user, for as long as it is kept.
pub struct Instance {
    asked: mpsc::UnboundedReceiver<Asked>,
    /// What others find it by.
    name: system::Name,
}

/// What an app finds as it starts.
pub enum Found {
    /// None of this version.
    Nobody(Instance),
    /// Another, which has shown its window if somebody opened this one.
    Another,
}

impl Instance {
    /// Does what others ask for, as long as the app runs.
    pub fn listen(self, cx: &App) {
        let Self { mut asked, name } = self;
        cx.spawn(async move |cx| {
            // Without it nobody would find this one.
            let _name = name;
            while let Some(asked) = asked.next().await {
                cx.update(|cx| match asked {
                    Asked::Open => menu_bar::show_window(cx),
                    #[cfg(target_os = "linux")]
                    Asked::Leave if crate::updates::is_replacing(cx) => {}
                    Asked::Leave => cx.quit(),
                });
            }
        })
        .detach();
    }
}
