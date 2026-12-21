# 0012. The data disk is flushed with fsync, not F_FULLFSYNC

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

Virtualization.framework turns a flush in the guest into one of three things
on the Mac: `F_FULLFSYNC` (the data is on the drive's medium), `fsync` (the
data is in the drive, possibly still in its cache) or nothing. The first
`hidecored` used `F_FULLFSYNC`, the safest.

containerd and `dockerd` keep their state in bolt databases and commit, with a
flush, at every step of a container's life. Measured on the Intel Mac through
`hidecored`, alternating the modes and restarting the daemon between them,
with other builds running (so the spread is wide; the order held in every
pair):

| Data disk | `docker run --rm --network none alpine true` |
|---|---|
| `F_FULLFSYNC` | 1.84–2.07 s |
| `fsync` | 0.22–0.45 s, and 0.60–0.93 s in a busier pair |
| nothing | 0.51–0.74 s, in that busier pair |

`F_FULLFSYNC` waits for the drive to empty its cache at every flush: that is
1.5 s of a container's start. Not flushing at all gains nothing measurable
over `fsync`.

## Decision

The data disk is flushed with `fsync`. The base image is read-only, so it has
nothing to flush. Before mounting the data disk, the agent checks it with
`e2fsck -p`, which repairs what can be repaired safely and refuses to mount a
disk with worse damage (33 ms on a clean disk).

## Alternatives considered

- **`F_FULLFSYNC`:** containers start five to eight times slower, to protect
  the last writes against a power cut.
- **No flush:** no faster than `fsync`, and a crash of macOS itself would
  then lose writes the guest believed safe.

## Consequences

- A crash of the guest, of `hidecored` or of macOS loses nothing the guest
  flushed. A power cut (a desktop Mac without a UPS; a laptop only with its
  battery gone) can lose the last few writes and leave ext4 to repair at the
  next boot, which the agent does on its own.
- The choice is per disk in `hidecore-platform` (`DiskSync`): if someone
  needs `F_FULLFSYNC`, it can become a setting without other changes.
