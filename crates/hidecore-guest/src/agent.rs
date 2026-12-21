use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hidecore_core::guest::{
    AGENT_PORT, AgentMessage, GUEST_PROTOCOL_VERSION, HostMessage, KernelRecord, MemInfo,
};
use hidecore_core::protocol::{FrameDecoder, encode};
use rustix::mount::{MountFlags, mount};
use rustix::process::{WaitOptions, getpid, wait};
use rustix::system::{RebootCommand, reboot, uname};
use rustix::time::{ClockId, Timespec, clock_settime};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_vsock::{VMADDR_CID_ANY, VsockAddr, VsockListener, VsockStream};

macro_rules! log {
    ($($arg:tt)*) => { eprintln!("hidecore-guest: {}", format_args!($($arg)*)) };
}

/// Memory held by [`HostMessage::Allocate`] until [`HostMessage::Free`].
type Held = Arc<Mutex<Vec<Vec<u8>>>>;

pub fn main() -> ExitCode {
    if getpid().is_init()
        && let Err(error) = init()
    {
        log!("init failed: {error}");
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            log!("no runtime: {error}");
            return halt();
        }
    };
    if let Err(error) = runtime.block_on(serve()) {
        log!("{error}");
    }
    halt()
}

/// PID 1 must never exit: the kernel would panic. Power off instead.
fn halt() -> ExitCode {
    if getpid().is_init() {
        rustix::fs::sync();
        let _ = reboot(RebootCommand::PowerOff);
    }
    ExitCode::FAILURE
}

/// The init system's duties: the kernel's filesystems, and reaping.
fn init() -> std::io::Result<()> {
    let mounts: [(&str, &str, &str, MountFlags); 6] = [
        (
            "proc",
            "/proc",
            "proc",
            MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC,
        ),
        (
            "sysfs",
            "/sys",
            "sysfs",
            MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC,
        ),
        ("devtmpfs", "/dev", "devtmpfs", MountFlags::NOSUID),
        (
            "tmpfs",
            "/run",
            "tmpfs",
            MountFlags::NOSUID | MountFlags::NODEV,
        ),
        (
            "tmpfs",
            "/tmp",
            "tmpfs",
            MountFlags::NOSUID | MountFlags::NODEV,
        ),
        (
            "cgroup2",
            "/sys/fs/cgroup",
            "cgroup2",
            MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC,
        ),
    ];
    for (source, target, fstype, flags) in mounts {
        fs::create_dir_all(target)?;
        if let Err(error) = mount(source, target, fstype, flags, None) {
            // devtmpfs may already be mounted by the kernel.
            if error != rustix::io::Errno::BUSY {
                log!("mounting {target}: {error}");
            }
        }
    }
    let _ = rustix::system::sethostname(b"hidecore");
    std::thread::spawn(|| {
        loop {
            match wait(WaitOptions::empty()) {
                Ok(_) => {}
                // No children: nothing to reap until one is started.
                Err(_) => std::thread::sleep(Duration::from_secs(5)),
            }
        }
    });
    Ok(())
}

async fn serve() -> std::io::Result<()> {
    let listener = VsockListener::bind(VsockAddr::new(VMADDR_CID_ANY, AGENT_PORT))?;
    log!("listening on vsock port {AGENT_PORT}");
    let held: Held = Arc::default();
    loop {
        let (stream, peer) = listener.accept().await?;
        let held = held.clone();
        tokio::spawn(async move {
            if let Err(error) = connection(stream, held).await {
                log!("connection from {peer:?}: {error}");
            }
        });
    }
}

async fn connection(mut stream: VsockStream, held: Held) -> std::io::Result<()> {
    let mut decoder = FrameDecoder::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = AsyncReadExt::read(&mut stream, &mut buffer).await?;
        if read == 0 {
            return Ok(());
        }
        decoder.push(&buffer[..read]);
        loop {
            let message = match decoder.next_message::<HostMessage>() {
                Ok(Some(message)) => message,
                Ok(None) => break,
                Err(error) => return Err(std::io::Error::other(error)),
            };
            let power_off = message == HostMessage::PowerOff;
            let reply = handle(message, &held).unwrap_or_else(|error| AgentMessage::Error {
                message: error.to_string(),
            });
            let frame = encode(&reply).map_err(std::io::Error::other)?;
            AsyncWriteExt::write_all(&mut stream, &frame).await?;
            AsyncWriteExt::flush(&mut stream).await?;
            if power_off {
                // Give the reply a moment to leave before the machine stops.
                tokio::time::sleep(Duration::from_millis(50)).await;
                reboot(RebootCommand::PowerOff)?;
            }
        }
    }
}

fn handle(message: HostMessage, held: &Held) -> std::io::Result<AgentMessage> {
    Ok(match message {
        HostMessage::Hello { version } => {
            if version != GUEST_PROTOCOL_VERSION {
                return Ok(AgentMessage::Error {
                    message: format!(
                        "the host speaks protocol {version}, this agent {GUEST_PROTOCOL_VERSION}"
                    ),
                });
            }
            AgentMessage::Hello {
                version: GUEST_PROTOCOL_VERSION,
                kernel: uname().release().to_string_lossy().into_owned(),
                uptime_ms: uptime_ms()?,
            }
        }
        HostMessage::Ping => AgentMessage::Pong,
        HostMessage::Mount { tag, path } => {
            fs::create_dir_all(&path)?;
            mount(
                tag.as_str(),
                path.as_str(),
                "virtiofs",
                MountFlags::empty(),
                None,
            )?;
            AgentMessage::Done
        }
        HostMessage::MountDisk { device, path } => {
            fs::create_dir_all(&path)?;
            mount(
                device.as_str(),
                path.as_str(),
                "ext4",
                MountFlags::NOATIME,
                Some(c"discard"),
            )?;
            AgentMessage::Done
        }
        HostMessage::MemInfo => {
            AgentMessage::MemInfo(MemInfo::parse(&fs::read_to_string("/proc/meminfo")?))
        }
        HostMessage::SetClock { secs, nanos } => {
            let time = Timespec {
                tv_sec: i64::try_from(secs).map_err(std::io::Error::other)?,
                tv_nsec: nanos.into(),
            };
            clock_settime(ClockId::Realtime, time)?;
            AgentMessage::Done
        }
        HostMessage::Allocate { mib } => {
            let mut block = vec![0u8; usize::try_from(mib << 20).map_err(std::io::Error::other)?];
            // Fill it with noise, as real programs leave data behind: zeros
            // would let the host compress it to nothing and hide the cost.
            let mut state = 0x9e37_79b9_7f4a_7c15_u64;
            for word in block.as_chunks_mut::<8>().0 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                *word = state.to_le_bytes();
            }
            held.lock().expect("never poisoned").push(block);
            AgentMessage::Done
        }
        HostMessage::Free => {
            let mut held = held.lock().expect("never poisoned");
            held.clear();
            held.shrink_to_fit();
            AgentMessage::Done
        }
        HostMessage::DropCaches => {
            rustix::fs::sync();
            fs::write("/proc/sys/vm/drop_caches", "3")?;
            AgentMessage::Done
        }
        HostMessage::WriteFile { path, mib } => {
            write_file(Path::new(&path), mib)?;
            AgentMessage::Done
        }
        HostMessage::Remove { path } => {
            fs::remove_file(&path)?;
            rustix::fs::sync();
            AgentMessage::Done
        }
        HostMessage::KernelLog => AgentMessage::KernelLog {
            records: kernel_log()?,
        },
        HostMessage::PowerOff => {
            rustix::fs::sync();
            AgentMessage::Done
        }
    })
}

/// Reads the kernel's log buffer from `/dev/kmsg`, one record per read,
/// without waiting for new ones.
fn kernel_log() -> std::io::Result<Vec<KernelRecord>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    let mut kmsg = fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open("/dev/kmsg")?;
    let mut records = Vec::new();
    let mut buffer = vec![0u8; 8192];
    loop {
        match kmsg.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                if let Some(record) = KernelRecord::parse(&String::from_utf8_lossy(&buffer[..read]))
                {
                    records.push(record);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
            // The oldest records were overwritten while reading: go on.
            Err(error) if error.raw_os_error() == Some(rustix::io::Errno::PIPE.raw_os_error()) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(records)
}

fn uptime_ms() -> std::io::Result<u64> {
    let text = fs::read_to_string("/proc/uptime")?;
    let seconds: f64 = text
        .split_whitespace()
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| std::io::Error::other("unreadable /proc/uptime"))?;
    Ok((seconds * 1000.0) as u64)
}

/// Writes `mib` MiB of non-zero data (so nothing can skip it as a hole) and
/// waits until it is on the disk.
fn write_file(path: &Path, mib: u64) -> std::io::Result<()> {
    let chunk: Vec<u8> = (0..1 << 20).map(|i| (i % 251) as u8 + 1).collect();
    let mut file = fs::File::create(path)?;
    for _ in 0..mib {
        file.write_all(&chunk)?;
    }
    file.sync_all()
}
