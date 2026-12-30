# M9 spike: a database whose container is paused and copied

What [ADR 0051](../adr/0051-a-volume-s-snapshot-is-taken-while-its-containers-stand-still.md) rests on.

- **Date:** 2026-12-30
- **Machine,** for the first two parts: a cloud VM with 4 processors and 16 GB, x86_64, Linux 6.18.44, no KVM. Its disk is ext4 on a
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

## How long it takes on a Mac

Measured on the Intel MacBook Pro of 2018, in hideCore's VM, with `cp -a`: a volume of 988 MB in 3,004 files,
800 MB of it in four and the rest of 64 kB each. The Mac was busy, with a load of 13.

| | s |
|---|---|
| From the disk | 7.6, 4.7, 4.9 |
| With the files in memory already | 0.9, 1.1, 0.9 |
| `sync` after it | 0.9–2.3 |

So the files are read before the pause, and written to the disk after it: 5 to 8 s of pause become about one.

## Through hideCore

`hidecore volume`, as steps 1 and 2 of the decision have it, on Debian 13 in QEMU without KVM, 2 processors,
3 GB, ext4. **Everything is many times slower there than on a computer.** PostgreSQL 18 had a volume of 160 MB,
and one client committed a row after another, each with the next number.

| | |
|---|---|
| Copies that start, with no gap in the numbers and the index right | 3 of 3: by itself, `--pause`, `--stop` |
| Rows that were committed before, and are missing | none |
| The longest that the client waited for a commit | 2.4 s |
| Back to it, back to the snapshot of now, and back once the volume was deleted | the rows of then, each time |

Then hideCore was killed with all that it had started (`SIGKILL`), as each step was said, 12 times: pausing,
copying, resuming, writing, stopping, starting, for a snapshot and for going back. Each time the volume had
all its rows of before or all of the snapshot, and no half of a snapshot was left. Containers that were
off for it ran again with the next start.

With real Docker, also in the tests (`crates/hidecore-client/tests/volume_snapshots.rs`): several containers, one
that only reads, one that is paused, one that comes in the middle, and a copy that takes longer than 30 s.

## Not tried

This code on a Mac, on WSL and on XFS, and databases that are not PostgreSQL.
