//! How the daemon talks to the agent inside the guest, over vsock.
//!
//! The same framing as the client protocol ([`crate::protocol`]): the host
//! connects to [`AGENT_PORT`], sends [`HostMessage::Hello`], and the agent
//! answers with its own. Then each request gets one reply.
//!
//! Streams (the Docker socket, published ports) use [`STREAM_PORT`]: each
//! connection starts with one frame, a [`StreamTarget`]. The Docker socket and
//! TCP ports then speak `hidecore-stream`'s frames, for its flow control; UDP
//! ports carry datagrams.
//!
//! What the guest needs before the daemon is there (its shares, its data
//! disk) comes on the kernel's command line, as a [`BootConfig`].
//!
//! Some requests exist to measure the guest (allocate memory, write a file):
//! the benchmarks and the M1 spike drive them, and they stay useful for
//! testing how the guest behaves under load.

use std::collections::BTreeMap;
use std::fmt;
use std::net::Ipv4Addr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::asks::Ask;
use crate::builder::{Builders, Limits, Reach, Whose};
use crate::costs::Inside;
use crate::desktop::Windows;
use crate::domains::Site;
use crate::files::Place;
use crate::kubernetes::{Cluster, Credentials, Room};
use crate::machine::{Choices, Machine, MachineJob, Measured, NewMachine, Session, Share};
use crate::volumes::{KeptVolume, SnapshotJob, VolumeJob, VolumeNow};

/// The vsock port the agent listens on.
pub const AGENT_PORT: u32 = 1024;

/// The vsock port for streams: one connection per forwarded connection.
pub const STREAM_PORT: u32 = 1025;

/// Bumped whenever a message changes incompatibly.
pub const GUEST_PROTOCOL_VERSION: u32 = 28;

/// Where a stream goes, sent as the first frame of a [`STREAM_PORT`]
/// connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamTarget {
    /// The Docker engine's API socket, in the docker environment. The agent
    /// waits for the engine to be up before connecting.
    Docker,
    /// A TCP port on the guest's loopback.
    Port { port: u16 },
    /// A UDP port on the guest's loopback, for one client on the Mac: the
    /// stream then carries datagrams both ways, each as [`datagram_header`]
    /// and its bytes.
    UdpPort { port: u16 },
    /// A TCP port of a container, published or not, on its own address. The
    /// agent says first, with [`AgentMessage::Done`] or an error, whether the
    /// container answers there.
    Container { id: String, port: u16 },
    /// The files of a volume, an image, a container or a machine, in the frames of [`crate::files`].
    Files { place: Place },
    /// Copies a volume, in the frames of [`crate::files`] with the messages of
    /// [`crate::volumes`].
    Volume { job: VolumeJob },
    /// A port a machine listens on, from inside its network. UDP is carried as
    /// for [`Self::UdpPort`].
    MachinePort {
        machine: String,
        port: u16,
        protocol: Protocol,
    },
    /// A TCP port a machine listens on. The agent says first whether it
    /// answers, as for [`Self::Container`].
    MachinePages { machine: String, port: u16 },
    /// Makes a machine. The agent answers with [`crate::machine::Progress`]
    /// frames until it is there or failed. If the host leaves, it is given up.
    NewMachine { machine: NewMachine },
    /// Does something that takes a while with a machine that is there. The agent answers as
    /// for a new one, and the stream closed before that gives it up. `room` is what may be
    /// taken of the host's disk, where the guest cannot see how full that is.
    MachineJob { job: MachineJob, room: Option<u64> },
    /// Does something with a volume's snapshots, as [`Self::MachineJob`] does with a machine.
    SnapshotJob { job: SnapshotJob, room: Option<u64> },
    /// A program in a machine that runs. The agent says first, with
    /// [`AgentMessage::Done`] or an error, whether it could start it; then the
    /// stream carries [`crate::machine::Piece`]s.
    Session { session: Session },
    /// An SSH server in a machine that runs. The agent says first, with
    /// [`AgentMessage::Done`] or an error, whether it speaks; then the stream is
    /// the server's connection.
    Ssh { machine: String },
    /// The connection of the program behind an [`AgentMessage::Asked`]. The host
    /// says first, with an [`crate::asks::Answer`], what comes of it.
    Asked { id: u64 },
    /// Turns the cluster on, or finds that it is (ADR 0038). The agent answers as for
    /// [`Self::NewMachine`]. `places` are folders below which everything is the host's. One in
    /// which nothing of the user's is stands still once nobody used it for as long as `rests`.
    Kubernetes {
        places: Vec<String>,
        rests: Option<Duration>,
    },
    /// The cluster's API, once it answers: the agent waits for one that is starting, and has
    /// one that stands still go on. It goes on while this is open, unless who asks only
    /// `looks` at what changes.
    KubernetesApi { looks: bool },
    /// A TCP port of a service in the cluster, by the address that it has there. The agent
    /// says first whether something answers, as for [`Self::Container`].
    Service { address: Ipv4Addr, port: u16 },
    /// A USB serial adapter that the host makes up (ADR 0046). The agent says first, with
    /// [`AgentMessage::Done`] or an error, whether the kernel takes it; then the stream is what
    /// the two say to each other, in USB/IP, until either side ends it. `speed` is as the kernel
    /// numbers it, and `name` is what the adapter has below `/dev/serial/by-id`.
    UsbSerial { speed: u32, name: String },
    /// Whether a program can open the adapter of this name. The kernel first asks it over its own
    /// stream what it is, so the agent waits for that, not for long. It says
    /// [`AgentMessage::Done`] or an error, and the stream ends.
    UsbThere { name: String },
    /// Gets BuildKit for the builders of the user's other computers (ADR 0045), or finds that it is
    /// here. The agent answers as for [`Self::NewMachine`].
    PrepareBuilders,
    /// The BuildKit of its own that another computer has here. The agent starts it if it does not
    /// run, and says first, with [`AgentMessage::Done`] or an error, whether it does. Then the
    /// stream is a gRPC connection to it, for the calls that a build makes. `limits` and `reach`
    /// are for all of its connections, and the last ones count: at once, but for the cache's share of
    /// the disk, which BuildKit reads when it starts.
    Builder {
        whose: Whose,
        limits: Limits,
        reach: Reach,
    },
    /// The windows of programs, for who shows them. The agent says first, with
    /// [`AgentMessage::Done`] or an error, whether there can be any; then the stream carries what
    /// `hidecore-desktop` says. A new one takes the place of the one before, which ends. It also
    /// ends some time after the last program did: nobody has to show anything then.
    Desktop,
}

/// The largest datagram a UDP stream carries: IPv4's limit.
pub const MAX_DATAGRAM: usize = 65_507;

/// What goes before a datagram in a UDP stream: its length, big-endian.
pub fn datagram_header(len: usize) -> [u8; 2] {
    debug_assert!(len <= MAX_DATAGRAM);
    (len as u16).to_be_bytes()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostMessage {
    Hello {
        version: u32,
    },
    Ping,
    MemInfo,
    /// What its memory and processors go to.
    Costs,
    /// Sets the guest's clock, after a resume.
    SetClock {
        /// Seconds and nanoseconds since the Unix epoch.
        secs: u64,
        nanos: u32,
    },
    /// Allocates and touches this much memory, and holds it until [`Self::Free`].
    Allocate {
        mib: u64,
    },
    Free,
    /// The certificates that the engine trusts beyond its own, each as PEM (ADR 0032).
    /// Docker waits for it where [`BootConfig::trust`] said that it comes.
    Trust {
        certificates: Vec<String>,
        /// What the user has for single registries.
        registries: Vec<RegistryFile>,
    },
    /// Asks which of these are not there for the Docker engine, which would make an empty
    /// folder of one that a container is to have. Answered with [`AgentMessage::Missing`].
    AreThere {
        paths: Vec<String>,
    },
    /// Drops the page cache, so the memory it held is free.
    DropCaches,
    /// Writes a file of `mib` MiB and syncs it.
    WriteFile {
        path: String,
        mib: u64,
    },
    /// Removes a file and syncs.
    Remove {
        path: String,
    },
    /// The kernel's log since boot, as far as its buffer reaches.
    KernelLog,
    /// Files the Mac changed, created, removed or renamed, by the paths the
    /// containers mount them at, or the machines have them: the agent makes
    /// the guest's kernel report each one to those who watch (ADR 0015).
    FileChanges {
        paths: Vec<String>,
    },
    /// Turns the connection into a feed: the agent sends
    /// [`AgentMessage::Containers`] at once and again whenever the running
    /// containers or their published ports change, until the connection
    /// closes.
    Subscribe,
    /// Asks to be told what the machines ask of the host, with an
    /// [`AgentMessage::Asked`] for each, until the connection closes. The host is
    /// always the one that connects: vsock does not say which machine or container
    /// a connection comes from.
    Asks,
    /// Starts a machine and waits until its system is up. `shares` are the
    /// host's folders for one without a list of its own, `hidden` are folders in
    /// them that no machine sees, also not by a list of its own, and `key` is the public
    /// key that opens it to `ssh`.
    StartMachine {
        name: String,
        shares: Vec<Share>,
        hidden: Vec<String>,
        key: Option<String>,
    },
    /// Shuts a machine down.
    StopMachine {
        name: String,
        /// It is only to sleep: not if a shell is open in it by now.
        asleep: bool,
    },
    /// Changes what was chosen for a machine. Its folders change when it
    /// starts next.
    SetMachine {
        name: String,
        choices: Choices,
    },
    /// Stops a machine and deletes it with its files.
    DeleteMachine {
        name: String,
    },
    /// Adds up what a machine's files take, for [`AgentMessage::Measured`].
    MeasureMachine {
        name: String,
    },
    /// Deletes a snapshot of a machine.
    ForgetSnapshot {
        name: String,
        snapshot: String,
    },
    /// Asks for the snapshots of all volumes: [`AgentMessage::KeptVolumes`].
    KeptVolumes,
    /// Adds up what the files of each volume take: [`AgentMessage::VolumeSizes`].
    VolumeSizes,
    /// Looks at a volume, for [`AgentMessage::VolumeNow`].
    VolumeNow {
        volume: String,
    },
    /// Deletes a snapshot of a volume.
    ForgetVolumeSnapshot {
        volume: String,
        snapshot: String,
    },
    /// Turns the cluster off, and leaves nothing of it running (ADR 0038).
    StopKubernetes,
    /// The same, and deletes it with its volumes.
    DeleteKubernetes,
    /// Asks for [`AgentMessage::Kubernetes`].
    KubernetesCredentials,
    /// Asks what the cluster takes on the disk.
    KubernetesRoom,
    /// Asks for [`AgentMessage::Builders`].
    Builders,
    /// Ends a builder with its connections. The next one starts it again.
    StopBuilder {
        whose: Whose,
    },
    /// The same, and deletes it with its cache.
    DeleteBuilder {
        whose: Whose,
    },
    /// Deletes all builders, and BuildKit.
    DeleteBuilders,
    /// Whether programs in containers and machines can have windows on the host's screen
    /// (ADR 0040, 5). They cannot until this is said, and it is to be said after each start of
    /// the guest. Answered once the sockets are there, or are gone together with every
    /// connection of a program.
    SetWindows {
        on: bool,
    },
    /// Runs a program in the guest system and returns its output: for
    /// diagnostics and tests, never for the daemon's own work.
    Run {
        argv: Vec<String>,
    },
    PowerOff,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentMessage {
    Hello {
        version: u32,
        /// `uname -r`.
        kernel: String,
        /// Milliseconds since the kernel started (`/proc/uptime`).
        uptime_ms: u64,
    },
    Pong,
    MemInfo(MemInfo),
    Costs(Inside),
    Measured(Measured),
    KeptVolumes {
        volumes: Vec<KeptVolume>,
    },
    /// In bytes, by name.
    VolumeSizes {
        sizes: BTreeMap<String, u64>,
    },
    VolumeNow(Box<VolumeNow>),
    KernelLog {
        records: Vec<KernelRecord>,
    },
    Output {
        /// The exit code, or `None` when a signal ended the program.
        code: Option<i32>,
        stdout: String,
        stderr: String,
    },
    /// A program in a machine asks the host for something, for
    /// [`HostMessage::Asks`]. It waits, not for long, for the host to fetch it
    /// with [`StreamTarget::Asked`].
    Asked {
        id: u64,
        machine: String,
        ask: Ask,
    },
    /// What there is, for [`HostMessage::Subscribe`]: how many containers run,
    /// every port they publish, every host folder or file they mount (within
    /// the shares) or a machine watches, sorted, and the containers.
    Containers {
        /// Whether Docker answers. Until it does, that nothing runs says nothing.
        #[serde(default)]
        docker: bool,
        running: u32,
        ports: Vec<PublishedPort>,
        mounts: Vec<String>,
        /// The containers that run, for their names (ADR 0021).
        sites: Vec<Site>,
        /// The host's folders that programs in machines watch: each with what
        /// is in it, but not with what is below that.
        folders: Vec<String>,
        /// Every machine, whether it runs or not.
        machines: Vec<Machine>,
        /// Why some of them are missing, for the user.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trouble: Option<String>,
        #[serde(default)]
        kubernetes: Cluster,
        #[serde(default)]
        windows: Windows,
    },
    /// Answers [`HostMessage::KubernetesRoom`].
    KubernetesRoom(Room),
    /// Answers [`HostMessage::KubernetesCredentials`].
    Kubernetes {
        credentials: Credentials,
    },
    Builders(Builders),
    /// Those of [`HostMessage::AreThere`] that are not.
    Missing {
        paths: Vec<String>,
    },
    /// The request was carried out.
    Done,
    Error {
        message: String,
    },
}

/// The guest's view of its memory, from `/proc/meminfo`, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemInfo {
    pub total: u64,
    pub free: u64,
    pub available: u64,
    pub cached: u64,
}

impl MemInfo {
    /// Parses the text of `/proc/meminfo`.
    pub fn parse(text: &str) -> Self {
        let mut info = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let kib: u64 = value
                .trim()
                .trim_end_matches("kB")
                .trim()
                .parse()
                .unwrap_or(0);
            let bytes = kib * 1024;
            match key {
                "MemTotal" => info.total = bytes,
                "MemFree" => info.free = bytes,
                "MemAvailable" => info.available = bytes,
                "Cached" => info.cached = bytes,
                _ => {}
            }
        }
        info
    }
}

/// One line of the kernel's log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelRecord {
    /// Syslog level: 0 is an emergency, 7 debugging.
    pub level: u8,
    /// Microseconds since the kernel started.
    pub micros: u64,
    pub message: String,
}

impl KernelRecord {
    /// Parses one record of `/dev/kmsg`: `prio,seq,micros,flags;message`,
    /// then optional continuation lines (` KEY=value`), which are left out.
    pub fn parse(record: &str) -> Option<Self> {
        let (header, rest) = record.split_once(';')?;
        let mut fields = header.split(',');
        let priority: u32 = fields.next()?.parse().ok()?;
        let _sequence = fields.next()?;
        let micros = fields.next()?.parse().ok()?;
        let message = rest.lines().next().unwrap_or_default().to_owned();
        Some(Self {
            level: (priority & 7) as u8,
            micros,
            message,
        })
    }
}

impl std::fmt::Display for KernelRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "[{:5}.{:06}] {}",
            self.micros / 1_000_000,
            self.micros % 1_000_000,
            self.message
        )
    }
}

/// A port a container publishes, which the Mac forwards on the same number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PublishedPort {
    pub port: u16,
    pub protocol: Protocol,
    pub exposure: Exposure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Tcp,
    Udp,
}

/// Where the Mac listens for a published port.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Exposure {
    /// `127.0.0.1` and `::1`: the default, as `-p 8080:80` asks.
    Loopback,
    /// Every interface: only when the container asks for it by address
    /// (`-p 0.0.0.0:8080:80`).
    Everywhere,
}

/// The guest's configuration at boot, passed on the kernel's command line as
/// `hidecore.share=TAG:PATH` (once per share), `hidecore.hybrid=PATH` (once
/// per folder), `hidecore.data=DEVICE` and `hidecore.machines=DEVICE`.
/// Paths are percent-encoded, since the command line splits on spaces.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BootConfig {
    /// virtio-fs tags and where they are mounted: the same path as on the
    /// host.
    pub shares: Vec<BootShare>,
    /// The block device of the data disk; `/dev/vdb` when unset.
    pub data_device: Option<String>,
    /// The block device of the machines' own disk, whose files can share their blocks
    /// (ADR 0037). `None`: there is none, and they are on the data disk.
    pub machines_disk: Option<String>,
    /// Rosetta is shared under [`ROSETTA_TAG`]: x86_64 programs run through
    /// it instead of QEMU (ADR 0014).
    pub rosetta: bool,
    /// Folders in the shares that containers keep on the data disk instead
    /// (ADR 0017), by their paths on the host.
    pub hybrid: Vec<String>,
    /// [`HostMessage::Trust`] comes, before which Docker is not to start.
    pub trust: bool,
}

/// A file that Docker reads for one registry, of `certs.d/REGISTRY/NAME`: a CA to trust
/// there (`.crt`), or a certificate to show it (`.cert`) with its key (`.key`).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RegistryFile {
    /// Its host, and port if it has one.
    pub registry: String,
    pub name: String,
    pub text: String,
}

impl RegistryFile {
    /// Whether it goes where it says and nowhere else.
    pub fn is_sound(&self) -> bool {
        let host = |byte: u8| byte.is_ascii_alphanumeric() || b".:-_[]".contains(&byte);
        let plain = |name: &str| !name.starts_with('.') && !name.contains(['/', '\0']);
        !self.registry.is_empty()
            && self.registry.bytes().all(host)
            && plain(&self.registry)
            && plain(&self.name)
            && [".crt", ".cert", ".key"]
                .iter()
                .any(|end| self.name.ends_with(end))
    }
}

/// Never the text, which may be a key: messages are shown in errors.
impl fmt::Debug for RegistryFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.registry, self.name)
    }
}

/// The virtio-fs tag of Rosetta's share.
pub const ROSETTA_TAG: &str = "rosetta";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootShare {
    pub tag: String,
    pub path: String,
}

impl BootConfig {
    pub const DEFAULT_DATA_DEVICE: &str = "/dev/vdb";

    /// The arguments to add to the kernel's command line.
    pub fn to_kernel_args(&self) -> String {
        let mut args = Vec::new();
        for share in &self.shares {
            args.push(format!(
                "hidecore.share={}:{}",
                percent_encode(&share.tag),
                percent_encode(&share.path)
            ));
        }
        if let Some(device) = &self.data_device {
            args.push(format!("hidecore.data={}", percent_encode(device)));
        }
        if let Some(device) = &self.machines_disk {
            args.push(format!("hidecore.machines={}", percent_encode(device)));
        }
        if self.rosetta {
            args.push("hidecore.rosetta=1".into());
        }
        if self.trust {
            args.push("hidecore.trust=1".into());
        }
        for folder in &self.hybrid {
            args.push(format!("hidecore.hybrid={}", percent_encode(folder)));
        }
        args.join(" ")
    }

    /// Reads the configuration from a kernel command line
    /// (`/proc/cmdline`), ignoring everything that is not hideCore's.
    pub fn from_kernel_args(cmdline: &str) -> Self {
        let mut config = Self::default();
        for arg in cmdline.split_whitespace() {
            if let Some(value) = arg.strip_prefix("hidecore.share=") {
                if let Some((tag, path)) = value.split_once(':') {
                    config.shares.push(BootShare {
                        tag: percent_decode(tag),
                        path: percent_decode(path),
                    });
                }
            } else if let Some(value) = arg.strip_prefix("hidecore.data=") {
                config.data_device = Some(percent_decode(value));
            } else if let Some(value) = arg.strip_prefix("hidecore.machines=") {
                config.machines_disk = Some(percent_decode(value));
            } else if let Some(value) = arg.strip_prefix("hidecore.hybrid=") {
                config.hybrid.push(percent_decode(value));
            } else if arg == "hidecore.rosetta=1" {
                config.rosetta = true;
            } else if arg == "hidecore.trust=1" {
                config.trust = true;
            }
        }
        config
    }

    pub fn data_device(&self) -> &str {
        self.data_device
            .as_deref()
            .unwrap_or(Self::DEFAULT_DATA_DEVICE)
    }
}

/// Encodes every byte but letters, digits and `/._-~` as `%XX`.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"/._-~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = text
                .get(i + 1..i + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{FrameDecoder, encode};

    #[test]
    fn meminfo() {
        let info = MemInfo::parse(
            "MemTotal:        2014020 kB\nMemFree:         1801236 kB\nMemAvailable:    1846348 kB\nBuffers:            4504 kB\nCached:            72812 kB\nHugePages_Total:       0\n",
        );
        assert_eq!(info.total, 2_014_020 * 1024);
        assert_eq!(info.free, 1_801_236 * 1024);
        assert_eq!(info.available, 1_846_348 * 1024);
        assert_eq!(info.cached, 72_812 * 1024);
    }

    #[test]
    fn messages_round_trip_through_frames() {
        let messages = [
            HostMessage::Hello {
                version: GUEST_PROTOCOL_VERSION,
            },
            HostMessage::SetClock {
                secs: 1_766_300_000,
                nanos: 123_456_789,
            },
            HostMessage::KernelLog,
            HostMessage::Subscribe,
            HostMessage::Run {
                argv: vec!["ip".into(), "addr".into()],
            },
            HostMessage::PowerOff,
        ];
        let mut decoder = FrameDecoder::new();
        for message in &messages {
            decoder.push(&encode(message).unwrap());
        }
        for message in &messages {
            assert_eq!(
                decoder.next_message::<HostMessage>().unwrap().as_ref(),
                Some(message)
            );
        }
        let json = serde_json::to_string(&AgentMessage::MemInfo(MemInfo::default())).unwrap();
        assert!(
            json.starts_with(r#"{"type":"mem_info","total":0"#),
            "{json}"
        );
    }

    #[test]
    fn parses_kernel_records() {
        let record = KernelRecord::parse(
            "6,339,5140900,-;NET: Registered PF_PACKET protocol family\n SUBSYSTEM=net\n",
        )
        .expect("a valid record");
        assert_eq!(record.level, 6);
        assert_eq!(record.micros, 5_140_900);
        assert_eq!(record.message, "NET: Registered PF_PACKET protocol family");
        assert_eq!(
            record.to_string(),
            "[    5.140900] NET: Registered PF_PACKET protocol family"
        );
        // Facility 3 (daemon), level 4.
        assert_eq!(KernelRecord::parse("28,1,0,-;x").map(|r| r.level), Some(4));
        assert_eq!(KernelRecord::parse("no header"), None);
    }

    #[test]
    fn boot_config_round_trips() {
        let config = BootConfig {
            shares: vec![
                BootShare {
                    tag: "home".into(),
                    path: "/Users/someone".into(),
                },
                BootShare {
                    tag: "volume".into(),
                    path: "/Volumes/ROG STRIX Arion/Git".into(),
                },
            ],
            data_device: Some("/dev/vdc".into()),
            machines_disk: Some("/dev/vdd".into()),
            rosetta: true,
            hybrid: vec!["/Users/someone/my app/node_modules".into()],
            trust: true,
        };
        let args = config.to_kernel_args();
        assert_eq!(
            args,
            "hidecore.share=home:/Users/someone hidecore.share=volume:/Volumes/ROG%20STRIX%20Arion/Git hidecore.data=/dev/vdc hidecore.machines=/dev/vdd hidecore.rosetta=1 hidecore.trust=1 hidecore.hybrid=/Users/someone/my%20app/node_modules"
        );
        let cmdline = format!("console=hvc0 root=/dev/vda ro {args} quiet");
        assert_eq!(BootConfig::from_kernel_args(&cmdline), config);
    }

    #[test]
    fn a_registry_s_files_stay_in_their_folder() {
        let file = |registry: &str, name: &str| RegistryFile {
            registry: registry.into(),
            name: name.into(),
            text: "secret".into(),
        };
        for (registry, name) in [
            ("shop.test:5000", "ca.crt"),
            ("[::1]:5000", "client.key"),
            ("_default", "a b.cert"),
        ] {
            assert!(file(registry, name).is_sound(), "{registry} {name}");
        }
        for (registry, name) in [
            ("", "ca.crt"),
            ("..", "ca.crt"),
            ("a/b", "ca.crt"),
            ("shop.test", "../ca.crt"),
            ("shop.test", ".crt"),
            ("shop.test", "hosts.toml"),
        ] {
            assert!(!file(registry, name).is_sound(), "{registry} {name}");
        }
        assert_eq!(
            format!("{:?}", file("shop.test", "a.key")),
            "shop.test/a.key"
        );
    }

    #[test]
    fn boot_config_defaults() {
        let config = BootConfig::from_kernel_args("console=hvc0 hidecore.share=broken");
        assert!(config.shares.is_empty());
        assert_eq!(config.data_device(), "/dev/vdb");
        // A stray percent sign is kept as it is.
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("a%2Gb"), "a%2Gb");
    }

    #[test]
    fn stream_targets() {
        let frame = encode(&StreamTarget::Port { port: 8080 }).expect("encodes");
        let mut decoder = FrameDecoder::new();
        decoder.push(&frame);
        assert_eq!(
            decoder.next_message::<StreamTarget>().expect("decodes"),
            Some(StreamTarget::Port { port: 8080 })
        );
    }

    #[test]
    fn ports_on_the_wire() {
        let ports = AgentMessage::Containers {
            docker: true,
            running: 1,
            mounts: vec!["/Users/someone/project".into()],
            sites: Vec::new(),
            folders: Vec::new(),
            machines: Vec::new(),
            trouble: None,
            kubernetes: Cluster::default(),
            windows: Windows::default(),
            ports: vec![PublishedPort {
                port: 8080,
                protocol: Protocol::Tcp,
                exposure: Exposure::Loopback,
            }],
        };
        let json = serde_json::to_string(&ports).expect("serializes");
        assert_eq!(
            json,
            r#"{"type":"containers","docker":true,"running":1,"ports":[{"port":8080,"protocol":"tcp","exposure":"loopback"}],"mounts":["/Users/someone/project"],"sites":[],"folders":[],"machines":[],"kubernetes":{"state":{"is":"off"},"pods":0,"kept":false,"paused":false},"windows":{"on":false,"programs":0,"waits":null}}"#
        );
        assert_eq!(
            serde_json::from_str::<AgentMessage>(&json).expect("parses"),
            ports
        );
    }
}
