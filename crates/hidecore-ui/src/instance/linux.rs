//! The first has a name on the session's D-Bus, and the next asks it.

use std::time::{Duration, Instant};

use futures::channel::mpsc;
use zbus::blocking::{Connection, connection};
use zbus::fdo::RequestNameFlags;

use super::{Asked, Found, Instance, PATIENCE};

const PATH: &str = "/io/github/youhide/hidecore";
const INTERFACE: &str = "io.github.youhide.hidecore.App";

struct Running(mpsc::UnboundedSender<Asked>);

#[zbus::interface(name = "io.github.youhide.hidecore.App")]
impl Running {
    /// Shows the window. `false` if a hideCore of another version is to open its own:
    /// this one leaves.
    fn open(&self, version: &str) -> bool {
        let asked = Asked::by(version);
        let same = matches!(asked, Asked::Open);
        let _ = self.0.unbounded_send(asked);
        same
    }
}

/// Its connection, which has the app's name.
pub type Name = Connection;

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

/// Has the one that runs quit, as its program is about to go. It does so for one of
/// another version that opens, and this is none.
pub fn leave() -> zbus::Result<()> {
    let connection = connection::Builder::session()?
        .method_timeout(PATIENCE)
        .build()?;
    let interface = Some(INTERFACE);
    connection.call_method(Some(crate::APP_ID), PATH, interface, "Open", &"none")?;
    Ok(())
}
