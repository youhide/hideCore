<div align="center">

<img src="assets/icons/hidecore.svg" width="112" alt="hideCore logo">

# hideCore

**Run everything. Natively.**

Docker containers and Linux machines on macOS, Linux and Windows: fast to
start, light when idle, free and open source. Written in Rust, as a sibling of
[hideTerm](https://github.com/youhide/hideTerm).

**[Architecture](docs/ARCHITECTURE.md)** · **[Roadmap](docs/ROADMAP.md)** · **[Benchmarks](docs/BENCHMARKS.md)** · **[Decisions](docs/adr/README.md)**

[![CI](https://github.com/youhide/hideCore/actions/workflows/ci.yml/badge.svg)](https://github.com/youhide/hideCore/actions/workflows/ci.yml)
[![Guest](https://github.com/youhide/hideCore/actions/workflows/guest.yml/badge.svg)](https://github.com/youhide/hideCore/actions/workflows/guest.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)
[![Rust](https://img.shields.io/badge/rust-stable-orange?logo=rust)](https://www.rust-lang.org)
![Platforms](https://img.shields.io/badge/platforms-macOS%20%7C%20Linux%20%7C%20Windows-lightgrey)
![Status](https://img.shields.io/badge/status-early%20development-yellow)

</div>

> [!NOTE]
> hideCore is in early development and does not run containers yet. Its Linux
> guest already boots on the Mac with Virtualization.framework, in 2.4 seconds
> on a 2018 Intel MacBook Pro, and answers the host over vsock
> ([the spike](docs/spikes/m1-hello-vm.md)). Follow along in the
> [roadmap](docs/ROADMAP.md).

## Why hideCore

<table>
<tr>
<td width="50%" valign="top">

### 🍃 Native
Apple's Virtualization.framework on macOS, the native kernel on Linux, WSL2
on Windows. No Electron, no QEMU. A small app drawn on the GPU with
[GPUI](https://gpui.rs).

</td>
<td width="50%" valign="top">

### 💤 Light when idle
An idle hideCore costs no CPU: the VM freezes when nothing uses it and wakes
on the next connection. Memory the containers no longer use goes back to the
system.

</td>
</tr>
<tr>
<td width="50%" valign="top">

### 🐳 Compatible
The real Docker Engine runs inside, so the `docker` CLI, Compose, buildx,
IDEs and Testcontainers work unchanged. Linux machines, too, for when a
container is not enough.

</td>
<td width="50%" valign="top">

### 📏 Fast, and measured
Every performance claim comes from a
[published benchmark method](docs/BENCHMARKS.md), losses included.
No account, no cloud, no telemetry.

</td>
</tr>
</table>

### Beyond the others

- **Projects first.** Containers grouped by Compose project, with their ports,
  logs and real memory cost at a glance.
- **Fast dependencies.** `node_modules`, `target` and `.venv` live on the VM's
  own disk while the code stays shared, so installs and builds run at native
  speed.
- **Plays well with others.** Runs next to OrbStack, Docker Desktop or Colima,
  on its own Docker context, and imports their images and volumes.
- **hideTerm inside.** Open a shell in any container or machine from the app,
  in [hideTerm](https://github.com/youhide/hideTerm).

## Platforms

| Platform | How | When |
|---|---|---|
| macOS 13+ (Apple silicon and Intel) | Virtualization.framework | First |
| Linux | Native kernel, no VM | After macOS |
| Windows 10/11 | WSL2 | After Linux |

## Building

hideCore builds with stable Rust. On macOS, `cargo run` signs each binary ad
hoc with the virtualization entitlement before running it. The Linux guest
(kernel and initramfs) is built in a container, as described in
[`guest/`](guest/); the Guest workflow publishes both architectures.

```bash
cargo test --workspace
cargo run --release -p hidecore-platform --example spike -- guest/out/x86_64
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.
