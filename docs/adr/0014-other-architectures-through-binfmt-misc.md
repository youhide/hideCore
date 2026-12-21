# 0014. Other architectures through binfmt_misc: Rosetta, then QEMU

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

Many images are published for amd64 only, and the M5 is arm64: a Docker
engine there must run them unchanged, `docker build --platform linux/amd64`
included. The other way round, an Intel Mac now and then meets an image built
only for arm64. The VM itself always runs the Mac's own architecture through
Virtualization.framework; only programs inside containers can be foreign.

Linux runs foreign executables through `binfmt_misc`: a rule matches an ELF
header and names an interpreter. With the `F` flag the kernel opens the
interpreter when the rule is registered, so it works in every container
whatever its root. The candidates:

- **Rosetta for Linux** (`VZLinuxRosettaDirectoryShare`, macOS 13+): Apple's
  translator, shared into the VM as a virtio-fs directory. The fastest on Apple
  silicon, but it exists only there, the user must have installed it, and its
  future is Apple's decision.
- **QEMU user mode** (`qemu-x86_64`, `qemu-aarch64`): slower, but it runs
  anywhere. Alpine packages it static, with its `binfmt_misc` rule, and ships
  its security fixes. GPL-2.0, run as its own program in the guest like the
  other GPL tools there.
- **FEX-Emu** (MIT): faster than QEMU on arm64, but it has no Alpine or musl
  build, links against glibc and would be ours to build, patch and update.

## Decision

The guest registers interpreters at boot, before any environment starts:

1. When the Mac has Rosetta installed and `vm.rosetta` is on (the default),
   the daemon shares it under the tag `rosetta` and says so on the kernel's
   command line (`hidecore.rosetta=1`). The agent mounts it at `/run/rosetta`
   and registers it for x86-64 executables.
2. The base image carries the other architecture's static QEMU
   (`qemu-x86_64` on arm64, `qemu-aarch64` on x86_64), and the agent registers
   every rule in `/usr/lib/binfmt.d`, except `qemu-x86_64` when Rosetta took
   its place.

Whether Rosetta is there is asked at runtime (`macos::rosetta()`), never
assumed from the Mac's architecture: the framework's class does not even
exist on Intel, and asking it there would abort. Without Rosetta installed the
daemon logs how to install it and goes on with QEMU, so hideCore never depends
on Rosetta.

## Consequences

- amd64 images run on every Apple silicon Mac; arm64 images run on Intel
  Macs, slowly. Verified on the Intel Mac (`alpine` for arm64 through QEMU);
  Rosetta is verified on the M5 with the first build it runs, the app's
  (M4).
- The base image grows by the emulator (7 MB, about 3 MB compressed).
- Rosetta's translation cache (`VZLinuxRosettaCachingOptions`, macOS 14+) is
  not used yet; it is measured on the M5 before it is.
- FEX-Emu can replace QEMU as the fallback once it can be built static from
  source in the guest's pipeline: the rule and the image change, nothing
  else.
