# M9 spike: the machines' own disk, when the power goes and when it is full

What [ADR 0037](../adr/0037-a-snapshot-is-a-clone-of-the-machine-s-files.md) says of the Mac's disk that clones, and its
proposal for volumes, rest on.

- **Date:** 2026-12-30
- **Machine:** a cloud VM with 4 processors and 16 GB, x86_64, Linux 6.18.44, no KVM. The guest ran in QEMU,
  emulated. **None of this is a Mac's time.**
- **With:** hideCore's own kernel, 6.18.70, with XFS. The tools of Alpine 3.25: `xfsprogs` 7.3.0, `e2fsprogs`.
- **Scripts:** [`machines-disk/`](machines-disk/).

## What it takes

| | |
|---|---|
| The kernel, x86_64 | 7.21 MB → 7.64 MB |
| `xfsprogs`, unpacked, with its two libraries | 1.46 MB |
| Making the file system, in the emulated guest | 0.17 s, once |
| Mounting it | 0.04 s |

**The tool's own choice is not ours.** `mkfs.xfs` 7.3.0 turns on `metadir` by itself, and Linux 6.18 answers
`EXPERIMENTAL metadata directory tree feature enabled. Use at your own risk!`. So the agent names every feature it wants, and those
it does not want, and a newer tool changes nothing. The kernel says nothing of the kind since.

## The power goes

`power.c` runs in the guest's kernel as its only program. It adds records to a file and waits for each with `fsync`,
changes a database in place with `fdatasync`, takes snapshots by cloning and renaming, exchanges two folders, deletes, and
writes files that nobody waits for. QEMU keeps every write, flush and discard. `cuts.py` then makes the disk as it
was at any moment, mounts it, looks for all that the guest had been told is on the disk, and has the file system's own checker look.
Three runs of the guest for each file system.

| What ends | What is lost | XFS | ext4 |
|---|---|---|---|
| The VM | nothing that macOS was given | 1,800 of 1,800 whole | 1,800 of 1,800 |
| macOS | any part of what was not flushed | 1,800 of 1,800 whole | 1,800 of 1,800 |
| The drive's cache, flushed or not | any part of the last 400 writes | 101 of 900 whole | 281 of 900 |

The last row is what `fsync` on the Mac does not promise ([ADR 0012](../adr/0012-docker-inside-the-vm.md)). Neither file
system can stand that, and there both lose in the same places:

| Of 900 cuts | XFS | ext4 |
|---|---|---|
| A file that was being written is wrong | 787 | 600 |
| A snapshot of the last moments is gone | 8 | 11 |
| The checker finds errors | 14 | 16 |
| It does not mount | 4 | 0 |
| A record that `fsync` had confirmed is gone | 2, after the repair | 1 |

XFS does not mount when its journal is torn. `xfs_repair` then asks for `-L`, which throws the journal away. After
that one of the four was whole but for the file that was being written, two had lost a record, and one still did not
mount. That is why the agent does not do it by itself.

## It is full

`full.sh`, on XFS.

- A file of its own is still written in place.
- **Blocks that are shared with a snapshot are not:** writing to them needs room for their own copy, and fails with
  `No space left on device`. A database in a machine that has a snapshot can fail on a full disk though its files do not grow. On ext4
  that cannot happen.
- Folders are exchanged, so a machine still goes back. A snapshot is deleted, and all can be written again.
- No clone and no new folder. The checker finds nothing wrong after.

**The Mac is full, and the disk's file cannot grow.** The daemon stops the VM before that, so this is for when it could not.
XFS refuses the write that did not fit, goes on, deletes, and writes again. ext4 ends its journal and is read-only until the VM starts
again. Once there is room, both mount after a restart, with their files, and the checker is content.

## It grows

700 MiB to 64 GiB with files in it and while mounted, by the kernel's own call and not by `xfs_growfs`: 0.23 s. The file on
the host took 347 MB then.

## A machine moves

The agent in hideCore's guest, with a real Alpine machine and a snapshot of it on the old disk.

- The first snapshot after the update asked to shut it down, moved it with its snapshot, and started it: 15 s in the emulated
  guest. The next one took 1.7 s with the machine running, and so did a copy of the machine.
- The files, their sums, a named pipe and the older snapshot were there after.
- **The power went,** six times while the files were copied and five times right after the machine had moved: it was there once each
  time, on one disk or on the other, whole and with its snapshot. Where it had not moved, it could right after.
- No cut hit the moment between the two renames. The agent's tests end it at every step of the move, there too, and look at
  both folders.
- With the file system's first block overwritten, Docker started and the machines on the other disk were listed. The list and
  `hidecore status` said why some may be missing, no machine could be made, and nothing else of that disk had changed. With the block
  back, all machines were.

## Should volumes be there, too?

`volumes.sh`, on the cloud VM's own kernel and disk, by the way a volume's snapshot is taken now
([ADR 0051](../adr/0051-a-volume-s-snapshot-is-taken-while-its-containers-stand-still.md)): on ext4 the files are read first, and the
containers stand still while they are copied into memory. Three times each. PostgreSQL 16, `pgbench` with 8 clients for 10 s.

| The containers stand still for | ext4, copied | XFS, cloned |
|---|---|---|
| A database of 2.4 GB, 1,049 files | 0.75–0.80 s | 0.03 s |
| One of 4.3 GB, 1,050 files | 1.4–1.5 s | 0.03 s |
| 158 MB in 40,000 small files | 0.5–0.6 s | 1.0 s |

| Transactions a second | ext4 | XFS |
|---|---|---|
| Before | 6,098, 6,171, 6,575 | 6,255, 6,347, 6,281 |
| After a snapshot, five rounds | 6,707, 6,166, 6,160, 6,366, 6,225 | 4,409, 3,701, 3,954, 5,445, 4,950 |

- What was read before was still in memory here. On the Intel Mac, whose VM has less of it, 1.4 GB stood still for 4 s of 5.5.
- Moving the database of 4.3 GB from ext4 to XFS took 4.0–4.8 s, all of it on the disk.
- **One volume alone cannot be elsewhere.** With Docker 29.10.1: when its folder is mounted from another disk, `docker volume rm`
  fails with `device or resource busy`. When it is a link, with `unable to remove a directory outside of the local volume root`. A
  volume made with the option `device=` can be removed, and its files stay. So all volumes move, or none.

## On an Intel Mac

- **Date:** 2026-12-30. **Machine:** MacBook Pro 2018, i7-8750H, 16 GB, macOS 15, with other programs at work: only what is
  far apart counts.
- **With:** hideCore as it is built for macOS, its data on an external SSD, and Alpine machines.

| | |
|---|---|
| From nothing to an answer of Docker, the VM included, without the second disk | 4.1 and 4.7 s, and 5.7 s the first time |
| With it | 3.9, 4.3 and 4.5 s |
| Formatting the disk, once | 0.14 s |
| Mounting it, and after the engine was killed | 0.02 s, 0.21 s |
| A machine of 1.7 GB moves, with two snapshots | 21 s |
| A snapshot of it while it runs, from then on | 0.5 s |
| One with a database of 3 GB at work | 2.7 s |
| Going back to a snapshot of 1.6 GB, and keeping what is there | 1.9 s |
| A second machine of 1.6 GB | 1.2 s |

The second disk's file shrank by the 2 GB of a machine that was deleted, not at once but within a minute: XFS tells of free blocks
as it writes its journal.

**A database after a snapshot.** PostgreSQL 19 with 2 GB of tables, `pgbench` with 8 clients for 10 s, in turns on both disks:

| Transactions a second | ext4 | XFS |
|---|---|---|
| Before any snapshot | 1,268, 1,015, 1,134 | 1,234, 1,026, 1,097 |
| After one, on XFS | 1,208, 1,118, 1,101, 772 | 618, 575, 562, 641, 309 |
| After it was deleted | 1,065, 931, 960 | 630, 357, 661 |
| After its files were copied anew | 968, 1,061 | 1,381, 1,173 |

Three of its tables' files were in 92,682 pieces, and the write-ahead log, 47 files, in 112. With only the tables copied anew and the old
log it was fast again (1,120 and 1,646). So it is the tables: a changed page goes to a place of its own.

## Not tried

- Apple silicon, and arm64 at all.
- A real drive that loses its cache. The third kind of cut is made up, and worse than any one drive.
