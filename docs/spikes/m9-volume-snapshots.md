# M9 spike: a database whose container is paused and copied

What [ADR 0051](../adr/0051-a-volume-s-snapshot-is-taken-while-its-containers-stand-still.md) rests on.

- **Date:** 2026-12-30
- **Machine:** a cloud VM with 4 processors and 16 GB, x86_64, Linux 6.18.44, no KVM. Its disk is ext4 on a
  virtual drive, and other builds were running. **None of this is a Mac's time.**
- **With:** Docker 29.10.1, PostgreSQL 18 (`postgres:18-alpine`). The copy was `cp -a --reflink=auto`, and not the
  agent's. Docker's containers were in cgroups of version 1.
- **Script:** [`volume-snapshots/database.sh`](volume-snapshots/database.sh).

## Paused, copied, and started

`pgbench` with 8 clients on a database of 20 branches, and one client beside it that writes a number down once
the database has said that it is committed. The volume had 635 MB at the end.

| | |
|---|---|
| Copies that start, with all sums and indexes right | 5 of 5 |
| Copies with every number that was written down before the pause | 5 of 5 |
| Stood still for | 0.31–0.53 s, into the kernel's memory. Writing it to the disk comes after |
| Errors that the clients saw | none |
| Rows left in an `UNLOGGED` table that had one | none |

## What goes wrong

- **The journal in a second volume.** Only the volume with the data went back, 20 s of work later. PostgreSQL
  did not start: `PANIC: could not locate a valid checkpoint record`.
- **An exchange under a container that is only paused.** It went on with the old files.
- **A long pause.** After 45 s, `pgbench` with 4 clients went on: 45,666 transactions, none failed. Docker had
  called the container unhealthy meanwhile, and healthy again within 3 s of its going on.
- **Btrfs, a file with `chattr +C`.** Cloning it into a new file fails (`EINVAL`), and works if that has the
  same flag first.

## Not tried

hideCore itself, a Mac, WSL, XFS, other databases, and more than one container that writes.
