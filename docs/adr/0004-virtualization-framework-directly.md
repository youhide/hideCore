# 0004. Virtualization.framework directly on macOS

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

On macOS, containers need a Linux VM. Boot time, memory, file sharing and
networking are where hideCore has to win, and all of them depend on how the VM
is driven.

## Decision

Drive Apple's Virtualization.framework directly from Rust, through
`objc2-virtualization`, in `hidecore-platform/src/macos/`: the only place in
the workspace where `unsafe` is allowed.

## Alternatives considered

- **QEMU (with HVF):** portable and featureful, but heavier, slower to boot, and
  its file sharing on macOS is worse than VirtioFS.
- **Lima or vfkit as an external process:** proven, but another runtime (Go)
  between hideCore and the VM, and less control over pause, memory and devices.
- **Apple's `container` tool:** Apple silicon only, one VM per container, and a
  newer macOS than we want to require.
- **Hypervisor.framework with our own VMM:** maximum control, but a VMM is a
  product of its own.

## Consequences

- One small, native process drives the VM: fast boot, VirtioFS, vsock, Rosetta,
  balloon, pause and resume, as Apple supports them.
- We are bound to what Apple exposes. Missing features (for example, free page
  reporting in the balloon) have to be worked around, not patched.
- Framework objects live on one dispatch queue; the backend bridges it to
  Tokio through channels.
- Every binary that creates a VM needs the `com.apple.security.virtualization`
  entitlement, so development builds are signed too.
