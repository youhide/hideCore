<div align="center">

<img src="assets/icons/hidecore.svg" width="112" alt="hideCore logo">

# hideCore

**Run everything. Natively.**

Docker containers and Linux machines on macOS, Linux and Windows: fast to
start, light when idle, free and open source. Written in Rust, as a sibling of
[hideTerm](https://github.com/youhide/hideTerm).

**[Website](https://hidecore.app/)** · **[Guide](docs/guide/index.md)** · **[Architecture](docs/ARCHITECTURE.md)** · **[Roadmap](docs/ROADMAP.md)** · **[Benchmarks](docs/BENCHMARKS.md)** · **[Decisions](docs/adr/README.md)**

[![CI](https://github.com/youhide/hideCore/actions/workflows/ci.yml/badge.svg)](https://github.com/youhide/hideCore/actions/workflows/ci.yml)
[![Guest](https://github.com/youhide/hideCore/actions/workflows/guest.yml/badge.svg)](https://github.com/youhide/hideCore/actions/workflows/guest.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)
[![Rust](https://img.shields.io/badge/rust-stable-orange?logo=rust)](https://www.rust-lang.org)
![Platforms](https://img.shields.io/badge/platforms-macOS%20%7C%20Linux%20%7C%20Windows-lightgrey)
![Status](https://img.shields.io/badge/status-early%20development-yellow)

<img src="site/assets/projects.webp" width="860" alt="The hideCore window: two Compose projects in a list, and one of them open beside it, with its services">

</div>

> [!NOTE]
> hideCore is young. It is made and used every day on an Intel Mac. It runs on Apple silicon too,
> where `amd64` images through Rosetta are still to be checked. On Linux it was tried in virtual
> machines, and on Windows on one computer with Windows 11.
> If something is wrong on yours, [tell us](https://github.com/youhide/hideCore/issues). The
> [roadmap](docs/ROADMAP.md) says what is done and what is next.

## Install

On macOS 13 or later, with [Homebrew](https://brew.sh):

```bash
brew install --cask youhide/tap/hidecore
```

| System | File |
|---|---|
| macOS, Apple silicon and Intel | [`hideCore-macos.dmg`](https://github.com/youhide/hideCore/releases/latest/download/hideCore-macos.dmg) |
| Windows 11 with WSL2 | [`hideCore-windows-x86_64-setup.exe`](https://github.com/youhide/hideCore/releases/latest/download/hideCore-windows-x86_64-setup.exe), which is [not signed](docs/guide/install.md#windows-says-that-it-does-not-know-the-publisher) |
| Debian, Ubuntu | `.deb` for [x86_64](https://github.com/youhide/hideCore/releases/latest/download/hidecore_amd64.deb) and [ARM](https://github.com/youhide/hideCore/releases/latest/download/hidecore_arm64.deb) |
| Fedora | `.rpm` for [x86_64](https://github.com/youhide/hideCore/releases/latest/download/hidecore.x86_64.rpm) and [ARM](https://github.com/youhide/hideCore/releases/latest/download/hidecore.aarch64.rpm) |
| Other Linux | AppImage for [x86_64](https://github.com/youhide/hideCore/releases/latest/download/hideCore-x86_64.AppImage) and [ARM](https://github.com/youhide/hideCore/releases/latest/download/hideCore-aarch64.AppImage) |

Open hideCore, or run `hidecore start`, and your `docker` commands go to it. If you
had another Docker engine, it stays as it was, and `hidecore migrate` copies its
images and volumes over. What Linux needs is in [its own page](docs/LINUX.md).
The app tells of new versions and installs them when you say so.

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
With no container running, everything stops and its memory goes back to the
system. With idle containers it can freeze instead, costing no CPU. The next
connection wakes it. On Linux there is no VM at all.

</td>
</tr>
<tr>
<td width="50%" valign="top">

### 🐳 Compatible
The real Docker Engine runs inside, so the `docker` CLI, Compose, buildx
and IDEs work unchanged. Tools that know no Docker contexts, such as
Testcontainers, need [one line](docs/guide/containers.md#tools-that-do-not-know-docker-contexts).
When a container is not enough, `hidecore machine create ubuntu` makes a Linux
machine.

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
  and `.venv` live on Linux' own disk while the code stays shared.
- **Linux machines.** Ubuntu, Debian, Fedora, Arch or Alpine, with their own
  init system, your user and your files, on a Mac and on Linux at the same paths. `ssh`, `scp`,
  `git` and editors reach them, with no port open. They share one Linux kernel with Docker.
- **Plays well with others.** Another Docker engine keeps running next to it, and going
  back is one click. `hidecore migrate` copies its images and volumes.
- **Names, not port numbers.** A project, container or machine with a web page is at
  `http://shop.hidecore.localhost`, without `-p` (in Safari, from macOS 26 on).
- **Your computer's commands from a machine.** Off, and turned on for one machine at a
  time: `mac open report.pdf` on a Mac, `host-exec` on Windows and Linux. Web pages open in
  your own browser either way.
- **Kubernetes when you ask.** One switch runs a small cluster on the same Docker, so an image you just
  built runs in a pod without a registry. The app shows its pods and services, with their logs and a shell, and
  each service has a name in the browser. Off, nothing of it runs.
- **Docker on your servers.** Add one that you reach by SSH, and see and run its containers, images and
  volumes in the same app.
- **A way back.** Take a snapshot of a machine or a volume before you change it, go back to it, or make a
  second one of it.
- **More for a machine.** On Linux and on a Mac its programs open windows on your desktop, on a Mac once you turn
  that on. On Linux and Windows it can run virtual machines, such as Android's emulator, with `/dev/kvm`.
- **A whole desktop.** On an Intel Mac, [hideOS](https://github.com/youhide/hideOS) runs in a window, as a computer of
  its own.
- **Activity that adds up.** What each container and machine uses, and where the rest of the
  memory goes, with what nobody uses
  ([ADR 0026](docs/adr/0026-memory-is-shown-by-who-holds-it.md)).
- **Projects first.** The app groups containers by Compose project, with their
  services, merged logs and domains.
- **No terminal needed.** Run an image, build a folder, open a Compose file, pull, push, and
  save volumes and images to files. What the app makes is there for `docker`, and the
  other way round.
- **A shell in one click.** The app opens a shell in any container or machine, in
  your terminal or in [hideTerm](https://github.com/youhide/hideTerm).

Planned: containers reachable by IP, other USB devices, builds on your other computers, and hideOS on more
systems. The [roadmap](docs/ROADMAP.md) has the order.

## Platforms

| Platform | How | When |
|---|---|---|
| macOS 13+ (Apple silicon and Intel) | Virtualization.framework | Now |
| Linux | Native kernel, no VM | Now |
| Windows 11, x64 (10 is not tried) | WSL2 | Now |

## Building

hideCore builds with stable Rust. On macOS, `cargo run` signs each binary ad
hoc with the virtualization entitlement before running it. The Linux guest
(a kernel and a base image) is built in a container, as described in
[`guest/`](guest/); the Guest workflow builds and boots it for both architectures.

```bash
cargo test --workspace
cargo run --release -p hidecore-platform --example spike -- guest/out/x86_64
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.

On Linux the app carries DejaVu Sans and DejaVu Sans Mono, for a computer without fonts, under
[their own license](assets/fonts/LICENSE-DejaVu.txt).
