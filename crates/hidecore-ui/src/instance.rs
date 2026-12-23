//! One app for a user: opened again on Linux, hideCore shows the window of the one
//! that runs, which may be away in the tray. The desktops there start a program
//! anew each time. The first has a name on the session's D-Bus, and the next asks it.

use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::App;
use zbus::blocking::Connection;
use zbus::fdo::RequestNameFlags;

use crate::{menu_bar, updates};

const PATH: &str = "/io/github/youhide/hidecore";
const INTERFACE: &str = "io.github.youhide.hidecore.App";

/// How long one may take that does not answer.
const PATIENCE: Duration = Duration::from_secs(10);

enum Asked {
    Open,
    /// For one of another version, as after a package was updated.
    Leave,
}

struct Running(mpsc::UnboundedSender<Asked>);

#[zbus::interface(name = "io.github.youhide.hidecore.App")]
impl Running {
    /// Shows the window. `false` if a hideCore of another version is to open its own:
    /// this one leaves.
    fn open(&self, version: &str) -> bool {
        let same = version == env!("CARGO_PKG_VERSION");
        let asked = if same { Asked::Open } else { Asked::Leave };
        let _ = self.0.unbounded_send(asked);
        same
    }
}

/// The app of this user, for as long as it is kept.
pub struct Instance {
    asked: mpsc::UnboundedReceiver<Asked>,
    /// What has its name.
    name: Connection,
}

/// What an app finds as it starts.
pub enum Found {
    /// None of this version.
    Nobody(Instance),
    /// Another, which has shown its window if somebody opened this one.
    Another,
}

/// Looks for one that runs. An error where nobody can say, as without a D-Bus. One that
/// comes `at_login` leaves another as it is.
pub fn find(at_login: bool) -> zbus::Result<Found> {
    let (tell, asked) = mpsc::unbounded();
    let connection = Connection::session()?;
    connection.object_server().at(PATH, Running(tell))?;
    let begin = Instant::now();
    loop {
        let flags = RequestNameFlags::DoNotQueue.into();
        match connection.request_name_with_flags(crate::APP_ID, flags) {
            Ok(_) => {
                return Ok(Found::Nobody(Instance {
                    asked,
                    name: connection,
                }));
            }
            Err(zbus::Error::NameTaken) if at_login => return Ok(Found::Another),
            Err(zbus::Error::NameTaken) if begin.elapsed() < PATIENCE => {}
            Err(error) => return Err(error),
        }
        let version = env!("CARGO_PKG_VERSION");
        let answer =
            connection.call_method(Some(crate::APP_ID), PATH, Some(INTERFACE), "Open", &version);
        // One that is just gone does not answer.
        if let Ok(answer) = answer {
            if answer.body().deserialize()? {
                return Ok(Found::Another);
            }
            // In line for the name, which this one has once the other is gone. That
            // may be a while: one that has just replaced itself first waits to see
            // this one open.
            connection.request_name_with_flags(crate::APP_ID, Default::default())?;
            return Ok(Found::Nobody(Instance {
                asked,
                name: connection,
            }));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

impl Instance {
    /// Does what others ask for, as long as the app runs.
    pub fn listen(self, cx: &App) {
        let Self { mut asked, name } = self;
        cx.spawn(async move |cx| {
            // It would be nobody's with the connection gone.
            let _name = name;
            while let Some(asked) = asked.next().await {
                cx.update(|cx| match asked {
                    Asked::Open => menu_bar::show_window(cx),
                    Asked::Leave if updates::is_replacing(cx) => {}
                    Asked::Leave => cx.quit(),
                });
            }
        })
        .detach();
    }
}
