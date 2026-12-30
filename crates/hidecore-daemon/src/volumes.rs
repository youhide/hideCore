//! Snapshots of Docker's volumes, on the host's side (ADR 0051). The agent does all of it; what
//! clients ask for goes there, and the engine stays up meanwhile.

use std::io;
use std::path::Path;
use std::sync::Arc;

use hidecore_core::guest::{AgentMessage, HostMessage, StreamTarget};
use hidecore_core::protocol::ServerMessage;
use hidecore_core::volumes::SnapshotJob;
use hidecore_platform::ipc::Stream;

use crate::engine::{Backend, Engine};
use crate::machines::{follow, question};
use crate::os;

/// Does what takes a while, and tells the client how it goes. One that leaves gives it up.
/// `disk` is the folder that the engine's disk is in.
pub async fn work<B: Backend>(
    client: Stream,
    engine: &Arc<Engine<B>>,
    job: SnapshotJob,
    disk: &Path,
) -> io::Result<()> {
    // Containers that are off for it ran, and are to return if the daemon ends now.
    let _still_busy = engine.keep_busy();
    let room = os::room(disk);
    follow(
        client,
        engine,
        StreamTarget::SnapshotJob { job, room },
        None,
    )
    .await
}

/// The snapshots of all volumes, also of those that are gone.
pub async fn kept<B: Backend>(engine: &Arc<Engine<B>>) -> io::Result<ServerMessage> {
    match question(engine, HostMessage::KeptVolumes).await? {
        AgentMessage::KeptVolumes { volumes } => Ok(ServerMessage::KeptVolumes { volumes }),
        other => Err(io::Error::other(format!("unexpected {other:?}"))),
    }
}

/// What the files of each volume take.
pub async fn sizes<B: Backend>(engine: &Arc<Engine<B>>) -> io::Result<ServerMessage> {
    match question(engine, HostMessage::VolumeSizes).await? {
        AgentMessage::VolumeSizes { sizes } => Ok(ServerMessage::VolumeSizes { sizes }),
        other => Err(io::Error::other(format!("unexpected {other:?}"))),
    }
}

/// A volume as it is now, with what there is of `disk` for a copy.
pub async fn now<B: Backend>(
    engine: &Arc<Engine<B>>,
    volume: String,
    disk: &Path,
) -> io::Result<ServerMessage> {
    match question(engine, HostMessage::VolumeNow { volume }).await? {
        AgentMessage::VolumeNow(mut now) => {
            now.room = os::room(disk).map_or(now.room, |here| here.min(now.room));
            Ok(ServerMessage::VolumeNow(now))
        }
        other => Err(io::Error::other(format!("unexpected {other:?}"))),
    }
}
