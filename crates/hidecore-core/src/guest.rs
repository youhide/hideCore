//! How the daemon talks to the agent inside the guest, over vsock.
//!
//! The same framing as the client protocol ([`crate::protocol`]): the host
//! connects to [`AGENT_PORT`], sends [`HostMessage::Hello`], and the agent
//! answers with its own. Then each request gets one reply.
//!
//! Some requests exist to measure the guest (allocate memory, write a file):
//! the benchmarks and the M1 spike drive them, and they stay useful for
//! testing how the guest behaves under load.

use serde::{Deserialize, Serialize};

/// The vsock port the agent listens on.
pub const AGENT_PORT: u32 = 1024;

/// Bumped whenever a message changes incompatibly.
pub const GUEST_PROTOCOL_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostMessage {
    Hello {
        version: u32,
    },
    Ping,
    /// Mounts the virtio-fs share `tag` at `path`, creating it if needed.
    Mount {
        tag: String,
        path: String,
    },
    /// Mounts an ext4 block device at `path`, with online discard.
    MountDisk {
        device: String,
        path: String,
    },
    MemInfo,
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
    KernelLog {
        records: Vec<KernelRecord>,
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
            HostMessage::Mount {
                tag: "home".into(),
                path: "/Users/ana".into(),
            },
            HostMessage::SetClock {
                secs: 1_766_300_000,
                nanos: 123_456_789,
            },
            HostMessage::KernelLog,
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
}
