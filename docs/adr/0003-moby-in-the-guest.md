# 0003. Run Moby in the guest; forward the Docker API, never reimplement it

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

Developers reach containers through the Docker API: the `docker` CLI, Compose,
buildx, IDEs, devcontainers, Testcontainers, CI scripts. They all expect the
real Docker Engine behind `docker.sock`, edge cases included. OrbStack, Colima
and Docker Desktop all run the real engine inside their VM.

## Decision

Run the Docker Engine (Moby's `dockerd`, on `containerd`, with BuildKit) inside
the guest, and forward its socket to the host. The daemon's socket is a thin
proxy that wakes the VM, counts activity and, for opted-in projects, adds
volume mounts at container creation; it implements no endpoint of its own.

## Alternatives considered

- **containerd with nerdctl only:** close to Docker's CLI, but no Docker API, so
  everything that speaks to the socket breaks.
- **Podman's Docker-compatible service:** good, but "nearly compatible" means a
  stream of edge-case issues with Compose and buildx.
- **Our own Docker API on containerd:** years of work to reach what Moby already
  is, and a moving target.

## Consequences

- Compatibility is the real engine's: anything that works with Docker works.
- The engine costs some memory in the guest (`dockerd` plus `containerd`); it is
  counted in the benchmarks.
- Moby, containerd, the Docker CLI, Compose and buildx are Apache-2.0: shipping
  them is fine. (Docker Desktop's license is about Docker Desktop, not the
  engine.)
- Changing the OCI runtime (`runc` to Youki) or offering a containerd-only mode
  later does not change this design.
