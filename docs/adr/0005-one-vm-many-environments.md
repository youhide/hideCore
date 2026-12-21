# 0005. One VM, many environments

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

Docker comes first, but Linux machines (an Ubuntu or Arch shell next to Docker)
are on the roadmap. One VM per machine would multiply boot time and memory. If
the guest is designed around "the dockerd", adding machines later means
redesigning the guest.

## Decision

Run a single VM. Its system is minimal; `hidecore-guest` runs *environments*,
isolated system containers that share the kernel, memory and data disk. The
`docker` environment is the first and always present; Linux machines are more
environments. The core's model and both protocols speak of environments from
the start.

## Alternatives considered

- **`dockerd` directly on the guest system:** simplest for M2, but machines
  would need a redesign or a second VM.
- **One VM per machine:** strongest isolation, but each costs a boot and its own
  memory.

## Consequences

- A new machine costs seconds and megabytes.
- The same idea maps to every host: system containers in the VM on macOS, on the
  host kernel on Linux, inside the WSL2 distribution on Windows.
- Environments are isolated like containers, not like VMs. Untrusted workloads
  need a separate VM (backlog).
- Whether environments are managed by our own code or by an existing tool
  (LXC/Incus) is decided in M5, by measurement; M2's `docker` environment can
  start simple.
