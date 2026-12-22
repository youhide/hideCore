<div align="center">

<img src="assets/icons/hidecore.svg" width="112" alt="hideCore logo">

# hideCore

**Run everything. Natively.**

Docker containers and Linux machines on macOS, Linux and Windows: fast to
start, light when idle, free and open source. Written in Rust, as a sibling of
[hideTerm](https://github.com/youhide/hideTerm).

**[Website](https://youhide.github.io/hideCore/)** · **[Guide](docs/guide/index.md)** · **[Architecture](docs/ARCHITECTURE.md)** · **[Roadmap](docs/ROADMAP.md)** · **[Benchmarks](docs/BENCHMARKS.md)** · **[Decisions](docs/adr/README.md)**

[![CI](https://github.com/youhide/hideCore/actions/workflows/ci.yml/badge.svg)](https://github.com/youhide/hideCore/actions/workflows/ci.yml)
[![Guest](https://github.com/youhide/hideCore/actions/workflows/guest.yml/badge.svg)](https://github.com/youhide/hideCore/actions/workflows/guest.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)
[![Rust](https://img.shields.io/badge/rust-stable-orange?logo=rust)](https://www.rust-lang.org)
![Platforms](https://img.shields.io/badge/platforms-macOS%20%7C%20Linux%20%7C%20Windows-lightgrey)
![Status](https://img.shields.io/badge/status-early%20development-yellow)

<img src="site/assets/projects.webp" width="860" alt="The hideCore window: two Compose projects in a list, and one of them open beside it, with its services">

</div>

> [!NOTE]
> hideCore is in early development and has no release yet. Built from source,
> it runs on an Intel Mac today: Docker containers, with Compose, buildx,
> published ports, bind mounts with hot reload and images for other
> architectures; Linux machines, with `ssh`; names for web pages; and the
> desktop app.
> The first build on Apple silicon is still to come: the
> [roadmap](docs/ROADMAP.md) says what is done and what is next.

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
With no container running, the VM stops and its memory goes back to the
system. With idle containers it can freeze instead, costing no CPU. The next
connection wakes it.

</td>
</tr>
<tr>
<td width="50%" valign="top">

### 🐳 Compatible
The real Docker Engine runs inside, so the `docker` CLI, Compose, buildx,
IDEs and Testcontainers work unchanged. When a container is not enough,
`hidecore machine create ubuntu` makes a Linux machine.

</td>
<td width="50%" valign="top">

### 📏 Fast, and measured
Every performance claim comes from a
[published benchmark method](docs/BENCHMARKS.md), losses included.
No account, no cloud, no telemetry.

</td>
</tr>
</table>

### And more

- **Fast dependencies.** In the projects you choose, `node_modules`, `target`
  and `.venv` live on the VM's own disk while the code stays shared.
- **Linux machines.** Ubuntu, Debian, Fedora, Arch or Alpine, with their own
  init system, your user and your files at the same paths. `ssh`, `scp`, `git`
  and editors reach them, with no port open. They share the VM with Docker.
- **Plays well with others.** Runs next to OrbStack, Docker Desktop or Colima,
  on its own Docker context. `hidecore migrate` copies their images and
  volumes.
- **Names, not port numbers.** A project, container or machine with a web page is at
  `http://shop.hidecore.localhost`, without `-p` (in Safari, from macOS 26 on).
- **Commands of the Mac's from a machine.** Off, and turned on for one machine at a
  time: `mac open report.pdf`. Web pages open in the Mac's browser either way.
- **Activity that adds up.** What each container and machine uses, and where the VM's
  memory goes, with what nobody uses
  ([ADR 0026](docs/adr/0026-memory-is-shown-by-who-holds-it.md)).
- **Projects first.** The app groups containers by Compose project, with their
  services, merged logs and domains.
- **A shell in one click.** The app opens a shell in any container or machine, in
  your terminal or in [hideTerm](https://github.com/youhide/hideTerm).

Planned: containers reachable by IP, and Kubernetes. The [roadmap](docs/ROADMAP.md)
has the order.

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
