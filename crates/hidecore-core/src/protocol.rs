//! How clients (the CLI, the app) talk to the daemon.
//!
//! A connection carries frames: a 4-byte big-endian length, then that many
//! bytes of JSON. The client opens with [`ClientMessage::Hello`]; the daemon
//! answers with its own, or with an error when the protocol versions differ.
//! Then each request gets one reply, but for [`ClientMessage::Watch`].
//!
//! [`FrameDecoder`] does no I/O: feed it whatever bytes arrived, take whole
//! messages out. Blocking and async code use it the same way.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::computer;
use crate::costs::Costs;
use crate::disk::{Compacted, DiskUse};
use crate::files::Place;
use crate::kubernetes::{Contents, Room};
use crate::machine::{Choices, Machine, MachineJob, Measured, NewMachine, Progress, Session};
use crate::model::Status;
use crate::volumes::{KeptVolume, SnapshotJob, VolumeJob, VolumeNow};

/// Bumped whenever a message changes incompatibly.
pub const PROTOCOL_VERSION: u32 = 1;

/// The largest frame either side accepts. Bulk data (logs, shells, the Docker
/// API) travels on connections of its own, never in frames.
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

const HEADER: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Hello {
        version: u32,
        client: String,
    },
    Status,
    /// What the VM costs, and what is in it. It does not wake the VM.
    Costs,
    Start,
    Stop,
    /// Ends the daemon, which stops the engine first. Answered before it
    /// does. For one that launchd does not run.
    Quit,
    /// Answered with a status at once, and with another whenever the engine's
    /// state changes, until the client closes the connection, which carries
    /// nothing else from then on. Watching is not use: it neither starts the
    /// engine nor keeps it from stopping.
    Watch,
    /// Looks into a volume, an image, a container or a machine while the engine runs. Answered with
    /// [`ServerMessage::Done`]; from then on the connection leads to the
    /// guest's agent, in the frames of [`crate::files`].
    Files {
        place: Place,
        /// Whether this is use, as saving a copy is: it wakes the VM, and
        /// keeps it up until the end. Looking is not.
        #[serde(default)]
        wake: bool,
    },
    /// Copies a volume, which is use: it wakes the VM, and keeps it up until the end.
    /// Answered with [`ServerMessage::Done`]; from then on the connection leads to the
    /// guest's agent, with the messages of [`crate::volumes`].
    Volume {
        job: VolumeJob,
    },
    /// Does something that takes a while with the snapshots of a volume (ADR 0051). Answered
    /// as [`Self::NewMachine`] is.
    SnapshotJob {
        job: SnapshotJob,
    },
    /// Asks for [`ServerMessage::KeptVolumes`].
    KeptVolumes,
    /// Asks for [`ServerMessage::VolumeSizes`].
    VolumeSizes,
    /// A volume as it is now, before something is done with it. Answered with
    /// [`ServerMessage::VolumeNow`].
    VolumeNow {
        volume: String,
    },
    /// Deletes a snapshot of a volume.
    ForgetVolumeSnapshot {
        volume: String,
        snapshot: String,
    },
    /// The machines there are, without waking the VM: as it last said.
    Machines,
    /// Makes a machine. Answered with [`ServerMessage::Progress`] until it is
    /// done or failed. The connection closed before that gives it up.
    NewMachine {
        machine: NewMachine,
    },
    /// Makes a whole computer, as [`Self::NewMachine`] makes a machine.
    NewComputer {
        computer: computer::NewComputer,
    },
    StartMachine {
        name: String,
    },
    StopMachine {
        name: String,
    },
    DeleteMachine {
        name: String,
    },
    /// Does something that takes a while with a machine that is there. Answered as
    /// [`Self::NewMachine`] is.
    MachineJob {
        job: MachineJob,
    },
    /// Adds up what a machine's files take: before a copy of them. Answered with
    /// [`ServerMessage::Measured`].
    MeasureMachine {
        name: String,
    },
    /// Deletes a snapshot of a machine.
    ForgetSnapshot {
        name: String,
        snapshot: String,
    },
    /// Changes what was chosen for a machine. Its folders change when it
    /// starts next.
    SetMachine {
        name: String,
        choices: Choices,
    },
    /// Whether the programs in a machine may run commands on this host, as its
    /// user.
    AllowCommands {
        name: String,
        on: bool,
    },
    /// Has a whole computer do something (ADR 0042). To be shown, it is started.
    OrderComputer {
        name: String,
        order: computer::Order,
    },
    /// Changes what was chosen for a whole computer, from its next start.
    SetComputer {
        name: String,
        choices: computer::Choices,
    },
    /// Deletes a whole computer that is off, with its disk.
    DeleteComputer {
        name: String,
    },
    /// Turns Kubernetes on (ADR 0038), now and whenever the engine starts. Answered as for
    /// [`Self::NewMachine`].
    TurnOnKubernetes,
    /// Turns it off. The cluster is kept.
    TurnOffKubernetes,
    /// Turns it off and deletes the cluster with its volumes.
    DeleteKubernetes,
    /// Asks for [`ServerMessage::KubernetesRoom`]. An engine that sleeps is not woken for it:
    /// then it is what the cluster took when it was looked at last.
    KubernetesRoom,
    /// Turns the connection into a feed of what runs in the cluster: a
    /// [`ServerMessage::Cluster`] now, and after each change. As watching the status, it is no
    /// use of the engine.
    WatchKubernetes,
    /// Deletes a pod of the cluster that is on.
    DeletePod {
        namespace: String,
        name: String,
        /// Another one may have its name by now, and stays.
        id: String,
    },
    /// Whether this computer's serial ports can go to Linux at all (ADR 0046).
    WantUsb {
        on: bool,
    },
    /// Gives one to Linux, now and whenever it is plugged in, or takes it back.
    GiveDevice {
        id: String,
        given: bool,
    },
    /// What the engine's disk takes of this computer, and what is in it. It wakes the engine.
    /// Answered with [`ServerMessage::Disk`].
    Disk,
    /// Gives back what the disk no longer needs. The engine stops for it, and starts again.
    /// Answered with [`ServerMessage::Progress`], and at the end with
    /// [`ServerMessage::Compacted`]. It goes on also if the client leaves.
    Compact {
        /// The folder for a copy of the disk's file, which goes once all is well.
        copy: Option<String>,
    },
    /// Leads to an SSH server in a machine, which is started if it does not run.
    /// Answered with [`ServerMessage::Done`]; from then on the connection is
    /// that server's.
    Ssh {
        machine: String,
    },
    /// Runs a program in a machine, which is started if it does not run.
    /// Answered with [`ServerMessage::Done`]; from then on the connection
    /// carries [`crate::machine::Piece`]s.
    Session {
        session: Session,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Hello {
        version: u32,
        server: String,
    },
    Status(Box<Status>),
    Costs(Costs),
    Measured(Measured),
    Machines {
        machines: Vec<Machine>,
    },
    Progress {
        progress: Progress,
    },
    /// What the cluster takes on the disk. `None`: there is none, or nobody looked yet.
    KubernetesRoom {
        room: Option<Room>,
    },
    Cluster(Contents),
    /// The volumes that have snapshots, also those that are gone.
    KeptVolumes {
        volumes: Vec<KeptVolume>,
    },
    /// What the files of each volume take on the disk, in bytes. Docker's own sizes count the
    /// holes of sparse files too, which take nothing. Those whose files are elsewhere have none.
    VolumeSizes {
        sizes: BTreeMap<String, u64>,
    },
    VolumeNow(Box<VolumeNow>),
    Disk(DiskUse),
    Compacted(Compacted),
    /// The request was carried out.
    Done,
    Error {
        message: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("a frame of {0} bytes is larger than the {MAX_FRAME} allowed")]
    TooLarge(usize),
    #[error("malformed message: {0}")]
    Json(#[from] serde_json::Error),
}

/// Encodes one message as a frame.
pub fn encode<T: Serialize>(message: &T) -> Result<Vec<u8>, FrameError> {
    let mut frame = vec![0; HEADER];
    serde_json::to_writer(&mut frame, message)?;
    let len = frame.len() - HEADER;
    if len > MAX_FRAME {
        return Err(FrameError::TooLarge(len));
    }
    let len = u32::try_from(len).expect("MAX_FRAME fits in a u32");
    frame[..HEADER].copy_from_slice(&len.to_be_bytes());
    Ok(frame)
}

/// Collects bytes from a connection and splits them into messages.
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buffer: Vec<u8>,
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds bytes read from the connection.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// The next whole message, or `None` until more bytes arrive. After
    /// [`FrameError::Json`] the next one can be read; after any other error the connection
    /// is out of step and must be closed.
    pub fn next_message<T: DeserializeOwned>(&mut self) -> Result<Option<T>, FrameError> {
        let Some(header) = self.buffer.first_chunk::<HEADER>() else {
            return Ok(None);
        };
        let len = u32::from_be_bytes(*header) as usize;
        if len > MAX_FRAME {
            return Err(FrameError::TooLarge(len));
        }
        if self.buffer.len() < HEADER + len {
            return Ok(None);
        }
        let message = serde_json::from_slice(&self.buffer[HEADER..HEADER + len]);
        self.buffer.drain(..HEADER + len);
        Ok(Some(message?))
    }

    /// Bytes received that do not make a whole frame yet.
    pub fn pending(&self) -> usize {
        self.buffer.len()
    }

    /// The bytes received after the last whole frame, for a connection that
    /// switches from frames to raw bytes (a stream after its header).
    pub fn into_remaining(self) -> Vec<u8> {
        self.buffer
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{EngineState, Environment, EnvironmentKind};

    fn status() -> ServerMessage {
        ServerMessage::Status(
            Status {
                state: EngineState::Frozen,
                environments: vec![Environment {
                    name: "docker".into(),
                    kind: EnvironmentKind::Docker,
                    running: true,
                }],
                machines: Vec::new(),
                computers: Vec::new(),
                domains: None,
                https: None,
                lost_ports: Vec::new(),
                certificates: None,
                lacking: Vec::new(),
                most_files: None,
                kvm_refuses: false,
                lacks_kvm: None,
                compacting: false,
                waits: None,
                fell: None,
                no_windows: None,
                machines_trouble: None,
                room: Default::default(),
                config: None,
                vm: None,
                kubernetes: Default::default(),
                usb: Default::default(),
            }
            .into(),
        )
    }

    #[test]
    fn messages_on_the_wire() {
        let hello = ClientMessage::Hello {
            version: PROTOCOL_VERSION,
            client: "hidecore-cli 0.0.1".into(),
        };
        let frame = encode(&hello).unwrap();
        let body = br#"{"type":"hello","version":1,"client":"hidecore-cli 0.0.1"}"#;
        assert_eq!(&frame[..4], &(body.len() as u32).to_be_bytes());
        assert_eq!(&frame[4..], body);
        assert_eq!(
            &encode(&ClientMessage::Status).unwrap()[4..],
            br#"{"type":"status"}"#
        );
    }

    #[test]
    fn decodes_frames_split_anywhere() {
        let messages = [
            status(),
            ServerMessage::Done,
            ServerMessage::Error {
                message: "no VM".into(),
            },
        ];
        let stream: Vec<u8> = messages
            .iter()
            .flat_map(|message| encode(message).unwrap())
            .collect();
        for chunk in 1..=stream.len() {
            let mut decoder = FrameDecoder::new();
            let mut decoded = Vec::new();
            for piece in stream.chunks(chunk) {
                decoder.push(piece);
                while let Some(message) = decoder.next_message::<ServerMessage>().unwrap() {
                    decoded.push(message);
                }
            }
            assert_eq!(decoded, messages, "chunks of {chunk} bytes");
            assert_eq!(decoder.pending(), 0);
        }
    }

    #[test]
    fn rejects_oversized_frames_before_reading_them() {
        let mut decoder = FrameDecoder::new();
        decoder.push(&(MAX_FRAME as u32 + 1).to_be_bytes());
        assert!(matches!(
            decoder.next_message::<ServerMessage>(),
            Err(FrameError::TooLarge(_))
        ));
    }

    #[test]
    fn rejects_malformed_json_and_moves_past_it() {
        let mut decoder = FrameDecoder::new();
        decoder.push(&3u32.to_be_bytes());
        decoder.push(b"{x}");
        assert!(matches!(
            decoder.next_message::<ServerMessage>(),
            Err(FrameError::Json(_))
        ));
        assert_eq!(decoder.pending(), 0);
    }

    #[test]
    fn keeps_what_follows_a_frame() {
        let mut bytes = encode(&"header").expect("encodes");
        bytes.extend_from_slice(b"GET / HTTP/1.1");
        let mut decoder = FrameDecoder::new();
        decoder.push(&bytes);
        assert_eq!(
            decoder.next_message::<String>().expect("decodes"),
            Some("header".into())
        );
        assert_eq!(decoder.into_remaining(), b"GET / HTTP/1.1");
    }
}
