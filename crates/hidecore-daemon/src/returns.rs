//! What ran when the daemon ended runs again when it is back, as after a login
//! (ADR 0010): the engine boots by itself, without waiting for somebody to use it.
//! In it Docker starts the containers with a restart policy, and the agent the
//! machines that are kept running.

use std::io;
use std::path::Path;
use std::sync::Arc;

use crate::engine::{Backend, Engine};

/// Boots the engine if `file` is there, and keeps it there while something runs in
/// the engine. For as long as the daemon runs.
pub async fn keep<B: Backend>(engine: Arc<Engine<B>>, file: impl AsRef<Path>) {
    let file = file.as_ref();
    let mut busy = engine.busy();
    let mut written = file.exists();
    if written {
        log!("something ran when hideCore ended: starting the engine for it");
        let engine = engine.clone();
        tokio::spawn(async move {
            if let Err(error) = engine.machine().await {
                log!("starting the engine: {error}");
            }
        });
    }
    while busy.changed().await.is_ok() {
        let now = *busy.borrow_and_update();
        let done = match now {
            _ if now == written => continue,
            true => std::fs::write(file, ""),
            false => std::fs::remove_file(file),
        };
        match done {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                log!("{}: {error}", file.display());
            }
            _ => written = now,
        }
    }
}
