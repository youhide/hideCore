//! The M1 spike: boots the guest with Virtualization.framework and measures
//! what the roadmap asks before anything is built on it.
//!
//! ```text
//! cargo run --release -p hidecore-platform --example spike -- guest/out/x86_64
//! ```
//!
//! The folder holds `kernel` and `base.img` from `guest/`; the spike makes a
//! new data disk each run. Name sections after it to run only those (the
//! boot always runs): `docker`, `vsock`, `virtiofs`, `pause`, `balloon`,
//! `pressure`, `disk`, `save`. `SPIKE_KERNEL_ARGS` adds to the kernel's
//! command line; `SPIKE_RUN` runs a command in the guest after the boot and
//! prints its output.
//! Prints a JSON report; the guest's console goes to `<work>/console.log`.

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("the spike runs on macOS");
}

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    match spike::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("spike: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(target_os = "macos")]
mod spike {
    use std::io::{Read, Write};
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::thread::sleep;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use hidecore_core::guest::{
        AGENT_PORT, AgentMessage, BootConfig, BootShare, GUEST_PROTOCOL_VERSION, HostMessage,
        MemInfo, STREAM_PORT, StreamTarget,
    };
    use hidecore_core::protocol::{FrameDecoder, encode};
    use hidecore_platform::macos::{Disk, DiskSync, Share, Vm, VmSpec, VmState};
    use serde_json::{Value, json};

    const MIB: u64 = 1 << 20;
    const MEMORY: u64 = 2048 * MIB;

    struct Agent {
        stream: UnixStream,
        decoder: FrameDecoder,
    }

    impl Agent {
        fn ask(&mut self, message: &HostMessage) -> Result<AgentMessage, String> {
            let frame = encode(message).map_err(|e| e.to_string())?;
            self.stream.write_all(&frame).map_err(|e| e.to_string())?;
            let mut buffer = [0u8; 4096];
            loop {
                if let Some(reply) = self
                    .decoder
                    .next_message::<AgentMessage>()
                    .map_err(|e| e.to_string())?
                {
                    if let AgentMessage::Error { message: error } = &reply {
                        return Err(format!("{message:?}: {error}"));
                    }
                    return Ok(reply);
                }
                let read = self.stream.read(&mut buffer).map_err(|e| e.to_string())?;
                if read == 0 {
                    return Err("the agent closed the connection".into());
                }
                self.decoder.push(&buffer[..read]);
            }
        }

        fn meminfo(&mut self) -> Result<MemInfo, String> {
            match self.ask(&HostMessage::MemInfo)? {
                AgentMessage::MemInfo(info) => Ok(info),
                other => Err(format!("unexpected {other:?}")),
            }
        }
    }

    pub fn run() -> Result<(), String> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let guest = PathBuf::from(args.first().map_or("guest/out/x86_64", String::as_str));
        let only = &args[args.len().min(1)..];
        let wants = |section: &str| only.is_empty() || only.iter().any(|s| s == section);
        let work = std::env::current_dir()
            .map_err(|e| e.to_string())?
            .join("target/spike");
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(work.join("share")).map_err(|e| e.to_string())?;
        // A new data disk, blank and sparse, as the daemon makes it: the
        // guest formats it.
        let disk = work.join("data.img");
        std::fs::File::create(&disk)
            .and_then(|file| file.set_len(8 << 30))
            .map_err(|e| e.to_string())?;

        if !Vm::is_supported() {
            return Err("this Mac cannot run VMs".into());
        }
        let share = work.join("share");
        let spec = VmSpec {
            kernel: guest.join("kernel"),
            initramfs: None,
            // SPIKE_KERNEL_ARGS adds to the command line, to look into the boot.
            command_line: format!(
                "console=hvc0 loglevel=4 root=/dev/vda rootfstype=erofs ro {} {}",
                BootConfig {
                    shares: vec![BootShare {
                        tag: "work".into(),
                        path: share.to_string_lossy().into_owned(),
                    }],
                    data_device: None,
                    machines_disk: None,
                    rosetta: false,
                    hybrid: Vec::new(),
                    trust: false,
                }
                .to_kernel_args(),
                std::env::var("SPIKE_KERNEL_ARGS").unwrap_or_default()
            ),
            cpus: 2,
            memory: MEMORY,
            console_log: work.join("console.log"),
            shares: vec![Share {
                tag: "work".into(),
                path: share.clone(),
                read_only: false,
            }],
            // The base image is vda, the data disk vdb.
            disks: vec![
                Disk {
                    path: guest.join("base.img"),
                    read_only: true,
                    sync: DiskSync::None,
                },
                Disk {
                    path: disk.clone(),
                    read_only: false,
                    sync: DiskSync::Fsync,
                },
            ],
            network: true,
            rosetta: None,
        };
        let mut vm = Vm::new(&spec)?;
        let mut report = serde_json::Map::new();

        // Boot: from start() to the agent's hello.
        let begin = Instant::now();
        vm.start()?;
        let started_ms = ms(begin);
        let mut agent = loop {
            match vm.connect(AGENT_PORT) {
                Ok(stream) => {
                    break Agent {
                        stream,
                        decoder: FrameDecoder::new(),
                    };
                }
                Err(_) if begin.elapsed() < Duration::from_secs(30) => {
                    sleep(Duration::from_millis(5))
                }
                Err(error) => return Err(format!("the agent never answered: {error}")),
            }
        };
        let hello = agent.ask(&HostMessage::Hello {
            version: GUEST_PROTOCOL_VERSION,
        })?;
        let boot_ms = ms(begin);
        let AgentMessage::Hello {
            kernel, uptime_ms, ..
        } = hello
        else {
            return Err(format!("unexpected {hello:?}"));
        };
        eprintln!("booted in {boot_ms:.0} ms (kernel {kernel}, guest uptime {uptime_ms} ms)");
        report.insert(
            "boot".into(),
            json!({ "start_returned_ms": started_ms, "agent_hello_ms": boot_ms, "guest_uptime_ms": uptime_ms, "kernel": kernel }),
        );

        // The kernel's own account of the boot.
        if let AgentMessage::KernelLog { records } = agent.ask(&HostMessage::KernelLog)? {
            let text: String = records.iter().map(|r| format!("{r}\n")).collect();
            std::fs::write(work.join("kernel.log"), text).map_err(|e| e.to_string())?;
        }

        if let Ok(command) = std::env::var("SPIKE_RUN") {
            let argv = command.split_whitespace().map(str::to_owned).collect();
            if let AgentMessage::Output {
                code,
                stdout,
                stderr,
            } = agent.ask(&HostMessage::Run { argv })?
            {
                eprintln!("{command}: {code:?}\n{stdout}{stderr}");
            }
        }

        // Docker: from start() to the engine's API answering over vsock.
        if wants("docker") {
            let version = docker_version(&vm, begin)?;
            let docker_ms = ms(begin);
            eprintln!("docker answered {docker_ms:.0} ms after start: {version}");
            report.insert(
                "docker".into(),
                json!({ "api_answered_ms": docker_ms, "version": version }),
            );
        }

        // Round trips over vsock.
        if wants("vsock") {
            let mut rtts: Vec<f64> = (0..500)
                .map(|_| {
                    let begin = Instant::now();
                    agent
                        .ask(&HostMessage::Ping)
                        .map(|_| begin.elapsed().as_secs_f64() * 1e6)
                })
                .collect::<Result<_, _>>()?;
            rtts.sort_by(f64::total_cmp);
            report.insert(
            "vsock_round_trip_us".into(),
            json!({ "median": rtts[rtts.len() / 2], "p95": rtts[rtts.len() * 95 / 100], "max": rtts[rtts.len() - 1] }),
        );
            eprintln!("vsock round trip: median {:.0} µs", rtts[rtts.len() / 2]);
        }

        // VirtioFS at the same path as on the Mac.
        if wants("virtiofs") {
            // Mounted at boot, from the kernel's command line.
            let share_path = share.to_string_lossy().into_owned();
            let begin = Instant::now();
            agent.ask(&HostMessage::WriteFile {
                path: format!("{share_path}/written-by-guest.bin"),
                mib: 256,
            })?;
            let seconds = begin.elapsed().as_secs_f64();
            let seen = std::fs::metadata(share.join("written-by-guest.bin"))
                .map_err(|e| e.to_string())?
                .len();
            report.insert(
            "virtiofs".into(),
            json!({ "same_path_mount": true, "write_mib_per_s": 256.0 / seconds, "host_sees_bytes": seen }),
        );
            eprintln!(
                "virtio-fs: {:.0} MiB/s written, host sees {} MiB",
                256.0 / seconds,
                seen / MIB
            );
        }

        // Pause and resume.
        if wants("pause") {
            let begin = Instant::now();
            vm.pause()?;
            let pause_ms = ms(begin);
            sleep(Duration::from_secs(3));
            let begin = Instant::now();
            vm.resume()?;
            let resume_ms = ms(begin);
            agent.ask(&HostMessage::Ping)?;
            let first_reply_ms = ms(begin);
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|e| e.to_string())?;
            agent.ask(&HostMessage::SetClock {
                secs: now.as_secs(),
                nanos: now.subsec_nanos(),
            })?;
            report.insert(
            "pause_resume".into(),
            json!({ "pause_ms": pause_ms, "resume_ms": resume_ms, "first_reply_after_resume_ms": first_reply_ms }),
        );
            eprintln!(
                "pause {pause_ms:.1} ms, resume {resume_ms:.1} ms, first reply after {first_reply_ms:.1} ms"
            );
        }

        // Memory: does the balloon give memory back to macOS?
        if wants("balloon") || wants("pressure") {
            let pid = vm_process().ok_or("no Virtualization.framework process found")?;
            let mut steps = Vec::new();
            let mut step = |name: &str, agent: &mut Agent| -> Result<(), String> {
                sleep(Duration::from_secs(3));
                let info = agent.meminfo()?;
                let host = footprint(pid).unwrap_or(0);
                let resident = rss(pid).unwrap_or(0);
                eprintln!(
                    "memory, {name}: host footprint {} MiB, resident {} MiB, guest available {} MiB",
                    host / MIB,
                    resident / MIB,
                    info.available / MIB
                );
                steps.push(json!({ "step": name, "host_footprint_mib": host / MIB, "host_resident_mib": resident / MIB, "guest_total_mib": info.total / MIB, "guest_available_mib": info.available / MIB }));
                Ok(())
            };
            step("booted", &mut agent)?;
            agent.ask(&HostMessage::Allocate { mib: 1200 })?;
            step("guest holds 1200 MiB", &mut agent)?;
            agent.ask(&HostMessage::Free)?;
            agent.ask(&HostMessage::DropCaches)?;
            step("guest freed it", &mut agent)?;
            vm.set_memory_target(1024 * MIB)?;
            step("balloon target 1024 MiB", &mut agent)?;
            vm.set_memory_target(512 * MIB)?;
            step("balloon target 512 MiB", &mut agent)?;
            let _ = std::fs::write(
                work.join("footprint-ballooned.txt"),
                footprint_text(pid).unwrap_or_default(),
            );
            if wants("pressure") {
                // Does macOS take the ballooned pages back when it needs memory?
                let mut pressure = Command::new("memory_pressure")
                    .args(["-l", "warn", "-Q"])
                    .spawn()
                    .map_err(|e| e.to_string())?;
                let begin = Instant::now();
                let mut lowest = u64::MAX;
                while begin.elapsed() < Duration::from_secs(45) {
                    sleep(Duration::from_secs(3));
                    let now = footprint(pid).unwrap_or(0);
                    lowest = lowest.min(now);
                    eprintln!(
                        "memory, host under pressure, {:.0} s: footprint {} MiB",
                        begin.elapsed().as_secs_f64(),
                        now / MIB
                    );
                }
                let _ = pressure.kill();
                let _ = pressure.wait();
                report.insert(
                    "pressure".into(),
                    json!({ "lowest_footprint_mib": lowest / MIB }),
                );
                step("host pressure over", &mut agent)?;
            } else {
                sleep(Duration::from_secs(20));
                step("balloon target 512 MiB, 20 s later", &mut agent)?;
            }
            vm.set_memory_target(MEMORY)?;
            step("balloon released", &mut agent)?;
            report.insert("memory".into(), Value::Array(steps));
        }

        // Disk: do deletions in the guest shrink the image on the Mac?
        if wants("disk") {
            // Mounted at boot, at /mnt/data.
            let empty = allocated(&disk)?;
            agent.ask(&HostMessage::WriteFile {
                path: "/mnt/data/big.bin".into(),
                mib: 1024,
            })?;
            let full = allocated(&disk)?;
            agent.ask(&HostMessage::Remove {
                path: "/mnt/data/big.bin".into(),
            })?;
            sleep(Duration::from_secs(3));
            let freed = allocated(&disk)?;
            report.insert(
            "disk".into(),
            json!({ "allocated_empty_mib": empty / MIB, "after_1024_mib_write_mib": full / MIB, "after_delete_mib": freed / MIB, "discard_shrinks_image": freed + 256 * MIB < full }),
        );
            eprintln!(
                "disk image: {} MiB empty, {} MiB after writing 1 GiB, {} MiB after deleting it",
                empty / MIB,
                full / MIB,
                freed / MIB
            );
        }

        // Save the VM's state, stop it to free everything, and restore it.
        if wants("save") {
            vm.savable()?;
            agent.ask(&HostMessage::Allocate { mib: 1200 })?;
            agent.ask(&HostMessage::Free)?;
            agent.ask(&HostMessage::DropCaches)?;
            let pid = vm_process().ok_or("no Virtualization.framework process found")?;
            let before = footprint(pid).unwrap_or(0);
            let state = work.join("state.vzsave");
            let begin = Instant::now();
            vm.pause()?;
            vm.save_state(&state)?;
            let save_ms = ms(begin);
            let size = std::fs::metadata(&state).map_err(|e| e.to_string())?;
            vm.stop()?;
            vm.wait_for(VmState::Stopped, Duration::from_secs(30))?;
            vm = Vm::new(&spec)?;
            sleep(Duration::from_secs(2));
            let stopped = footprint(pid).unwrap_or(0);
            eprintln!(
                "save: {save_ms:.0} ms, file {} MiB ({} MiB on disk); footprint {} MiB before, {} MiB once stopped",
                size.len() / MIB,
                size.blocks() * 512 / MIB,
                before / MIB,
                stopped / MIB
            );

            let begin = Instant::now();
            vm.restore_state(&state)?;
            let restore_ms = ms(begin);
            vm.resume()?;
            agent = loop {
                match vm.connect(AGENT_PORT) {
                    Ok(stream) => {
                        break Agent {
                            stream,
                            decoder: FrameDecoder::new(),
                        };
                    }
                    Err(_) if begin.elapsed() < Duration::from_secs(30) => {
                        sleep(Duration::from_millis(5))
                    }
                    Err(error) => return Err(format!("no agent after restoring: {error}")),
                }
            };
            agent.ask(&HostMessage::Ping)?;
            let wake_ms = ms(begin);
            let pid = vm_process().ok_or("no Virtualization.framework process found")?;
            let restored = footprint(pid).unwrap_or(0);
            sleep(Duration::from_secs(10));
            let settled = footprint(pid).unwrap_or(0);
            eprintln!(
                "restore: {restore_ms:.0} ms, agent answers after {wake_ms:.0} ms; footprint {} MiB, {} MiB 10 s later",
                restored / MIB,
                settled / MIB
            );
            report.insert(
                "save_restore".into(),
                json!({ "save_ms": save_ms, "file_mib": size.len() / MIB, "file_on_disk_mib": size.blocks() * 512 / MIB, "footprint_before_mib": before / MIB, "footprint_stopped_mib": stopped / MIB, "restore_ms": restore_ms, "agent_after_restore_ms": wake_ms, "footprint_restored_mib": restored / MIB, "footprint_restored_10s_mib": settled / MIB }),
            );
        }

        // Power off.
        let begin = Instant::now();
        agent.ask(&HostMessage::PowerOff)?;
        vm.wait_for(VmState::Stopped, Duration::from_secs(30))?;
        report.insert("power_off_ms".into(), json!(ms(begin)));

        println!(
            "{}",
            serde_json::to_string_pretty(&Value::Object(report)).expect("plain data")
        );
        Ok(())
    }

    /// Asks the Docker engine for its version through a stream, as the
    /// daemon's proxy will, retrying until it answers or 30 s pass.
    fn docker_version(vm: &Vm, begin: Instant) -> Result<String, String> {
        loop {
            let answer = (|| -> Result<String, String> {
                let mut stream = vm.connect(STREAM_PORT)?;
                let mut request = encode(&StreamTarget::Docker).map_err(|e| e.to_string())?;
                let get = b"GET /version HTTP/1.1\r\nHost: docker\r\nConnection: close\r\n\r\n";
                request.extend_from_slice(&hidecore_stream::header(
                    hidecore_stream::DATA,
                    get.len() as u32,
                ));
                request.extend_from_slice(get);
                stream.write_all(&request).map_err(|e| e.to_string())?;
                // Far less than a window comes back, so no credit is due.
                let mut response = Vec::new();
                loop {
                    let mut header = [0; 5];
                    stream.read_exact(&mut header).map_err(|e| e.to_string())?;
                    let [kind, number @ ..] = header;
                    match kind {
                        hidecore_stream::DATA => {
                            let begin = response.len();
                            response.resize(begin + u32::from_be_bytes(number) as usize, 0);
                            stream
                                .read_exact(&mut response[begin..])
                                .map_err(|e| e.to_string())?;
                        }
                        hidecore_stream::END => break,
                        _ => {}
                    }
                }
                let response = String::from_utf8_lossy(&response);
                let body = response
                    .split_once("\r\n\r\n")
                    .map(|(_, body)| body)
                    .filter(|_| response.starts_with("HTTP/1.1 200"))
                    .ok_or_else(|| format!("unexpected answer: {response:.200}"))?;
                let version: Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
                Ok(format!(
                    "Docker {} (API {})",
                    version["Version"].as_str().unwrap_or("?"),
                    version["ApiVersion"].as_str().unwrap_or("?")
                ))
            })();
            match answer {
                Ok(version) => return Ok(version),
                Err(_) if begin.elapsed() < Duration::from_secs(30) => {
                    sleep(Duration::from_millis(5))
                }
                Err(error) => return Err(format!("docker never answered: {error}")),
            }
        }
    }

    fn ms(since: Instant) -> f64 {
        since.elapsed().as_secs_f64() * 1000.0
    }

    /// Bytes the file really takes on disk (it is sparse).
    fn allocated(path: &Path) -> Result<u64, String> {
        Ok(std::fs::metadata(path).map_err(|e| e.to_string())?.blocks() * 512)
    }

    /// The newest process that hosts a Virtualization.framework VM.
    fn vm_process() -> Option<u32> {
        let output = Command::new("pgrep")
            .args(["-n", "-f", "com.apple.Virtualization.VirtualMachine"])
            .output()
            .ok()?;
        String::from_utf8_lossy(&output.stdout).trim().parse().ok()
    }

    /// Resident memory, from `ps` (KiB).
    fn rss(pid: u32) -> Option<u64> {
        let output = Command::new("ps")
            .args(["-o", "rss=", "-p"])
            .arg(pid.to_string())
            .output()
            .ok()?;
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse::<u64>()
            .ok()
            .map(|kib| kib * 1024)
    }

    fn footprint_text(pid: u32) -> Option<String> {
        let output = Command::new("footprint")
            .args(["-p"])
            .arg(pid.to_string())
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn footprint(pid: u32) -> Option<u64> {
        let output = Command::new("footprint")
            .args(["-f", "bytes", "--noCategories", "-p"])
            .arg(pid.to_string())
            .output()
            .ok()?;
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .find_map(|line| line.trim().strip_prefix("phys_footprint:"))
            .and_then(|value| value.trim().trim_end_matches('B').trim().parse().ok())
    }
}
