# 0009. Apple silicon first, Intel supported

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

The development machine is an Intel MacBook Pro from 2018, which stops at
macOS 15. Apple announced that macOS 26 is the last release for Intel Macs, and
the people hideCore is for use Apple silicon; so does the owner, on an M5 that
runs OrbStack today. Rosetta for Linux VMs exists only on Apple silicon.

## Decision

Apple silicon is the primary target: its numbers decide releases, and features
that exist only there (Rosetta) are first-class. Intel Macs on macOS 13 or later
stay supported and tested, with Apple-silicon-only features turned off at
runtime.

## Consequences

- Everything is built and tried on both Macs before a release; the universal
  app bundle carries both architectures, as hideTerm's does.
- The guest image is built for arm64 and x86_64.
- Work that needs Apple silicon (Rosetta, its benchmarks) is done on the M5,
  through the finished product the owner uses there ([ADR 0010](0010-memory-comes-back-by-stopping.md)).
- Dropping Intel later is a new ADR, not a silent change.
