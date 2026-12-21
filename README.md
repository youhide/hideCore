# hideCore

**Run everything. Natively.**

hideCore runs Docker containers and Linux machines on macOS, Linux and Windows:
fast to start, light when idle, native on every platform, and free and open
source. Written in Rust, from the makers of [hideTerm](https://github.com/youhide/hideTerm).

> **Status: planning.** Nothing works yet. The architecture, the roadmap and
> the benchmark method are written; code comes next.

## Why hideCore

- **Native.** Apple's Virtualization.framework on macOS, the native kernel on
  Linux, WSL2 on Windows. No Electron, no QEMU.
- **Light.** An idle hideCore costs no CPU: the VM freezes when nothing uses it
  and wakes on the next connection. Unused memory goes back to the system.
- **Compatible.** The real Docker Engine runs inside, so the `docker` CLI,
  Compose, buildx, IDEs and Testcontainers work unchanged.
- **Plays well with others.** Runs next to OrbStack, Docker Desktop or Colima,
  on its own Docker context, and imports their images and volumes.
- **Fast, and measured.** Every performance claim comes from a
  [published benchmark method](docs/BENCHMARKS.md), losses included.
- **Private.** No account, no cloud, no telemetry.

## Platforms

| Platform | How | When |
|---|---|---|
| macOS 13+ (Apple silicon and Intel) | Virtualization.framework | First |
| Linux | Native kernel, no VM | After macOS |
| Windows 10/11 | WSL2 | After Linux |

## Documentation

- [Architecture](docs/ARCHITECTURE.md): how hideCore is built.
- [Roadmap](docs/ROADMAP.md): what comes, in which order.
- [Benchmark method](docs/BENCHMARKS.md): how performance is measured.
- [Decisions](docs/adr/README.md): why it is built this way.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.
