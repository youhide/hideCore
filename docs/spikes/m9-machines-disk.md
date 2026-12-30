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

The last row is what `fsync` on the Mac does not promise ([ADR 0012](../adr/0012-the-data-disk-is-flushed-with-fsync.md)). Neither file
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

## Can the pieces be avoided, or mended?

`pieces.sh`, `costs.sh` and `mend.sh`, on the cloud VM's own kernel (6.18.44) and disk, on 2026-12-30. PostgreSQL 16 with 1.9 GB,
`pgbench` with 8 clients. A round is 40,000 transactions and the checkpoint after them, so that every variant has as much to write
and nothing of it is left for later. The variants took turns. Medians, with the lowest and the highest:

| Transactions a second, with the checkpoint | XFS as it is, 128 KiB | Hint of 4 KiB | Hint of 8 KiB |
|---|---|---|---|
| Databases | 8 | 5 | 4 |
| Before any snapshot | 4,843 (3,405–5,934) | 4,728 (3,530–5,482) | 4,691 (1,628–5,428) |
| After one, first round | 2,602 (2,358–2,870) | 2,687 (2,200–2,886) | 2,564 (2,343–2,852) |
| Third round | 2,350 (1,989–2,750) | 3,352 (2,850–4,318) | 3,727 (2,549–4,103) |
| Fifth round | **2,136** (2,086–2,544) | **3,960** (3,671–5,074) | **4,561** (4,194–4,822) |
| After it was deleted, third round | **2,721** (2,592–2,825) | **4,434** (3,634–5,507) | **4,885** (4,151–5,387) |

| | XFS as it is | 4 KiB | 8 KiB |
|---|---|---|---|
| Pieces of the tables after five rounds, and once the snapshot was deleted | 192,000, 114,000 | 193,000, 208,000 | 193,000, 208,000 |
| What a snapshot took by then | 3.4 GB | 2.2 GB | 2.2 GB |
| Reading the whole table: before, with a snapshot, once it was deleted | 1.0, 12.8, 2.7 s | 1.1, 5.5, 5.0 s | 1.2, 5.3, 3.9 s |
| The next snapshot of this database stands still for | 1.8 s | 2.8 s | not measured |

- **A larger hint does not help.** With 1 MiB and with 16 MiB, once each: 2,615 and 2,441 in the fifth round, 2,509 and 2,724 after the
  snapshot was deleted, as many pieces, and 0.5 GB more for the snapshot.
- **A smaller one does.** Then a page that changes takes a place of its own size, and not 128 KiB of which the rest is set aside. Without that
  the database is nearly as fast again once most of its pages have moved.
- **So it is not the number of pieces that makes writing slow:** there are more of them with the small hint. As many writes
  reached the disk in all cases, about 95,000 of 1.1 GB in a round. Why they take twice as long, we do not know.
- 32 KiB, twice, was in between: 2,892 in the fifth round, 2,832 at the end.
- The hint is given once, when the disk is formatted: `-d cowextsize=1`, in blocks. Alpine's `mkfs.xfs` 7.3.0 takes it, and all folders,
  files and clones have it from there.

**What the small hint costs**, with a file of 1 GB, three times each:

| | As it is | 4 KiB |
|---|---|---|
| Written anew in order after a snapshot, 1 GB | 0.66–1.01 s, 1 piece | 0.65–0.99 s, 1 piece |
| 200,000 random pages of 8 KB after one | 5.4–10.9 s, 45,000 pieces | 6.5–6.7 s, 115,000 pieces |
| The next snapshot of that file stands still for | 0.7–1.0 s | 1.4–1.7 s |

Right after a snapshot was deleted, the next one takes longer in both: up to 1.3 s and 5.6 s. XFS gives the blocks back in the
background, after `rm` has ended.

**Mending** is `mend.c`, which does what `xfs_fsr` does: it copies a file to one without a name, and has XFS exchange what the two consist
of. XFS refuses if somebody wrote meanwhile. The snapshot was deleted, and the database up, with nobody at work. Two databases each:

| | XFS as it is | 4 KiB |
|---|---|---|
| Pieces before and after | 116,000, 2,200 | 208,000, 5 |
| Took, for 1.9 GB | 12.3 s | 12.5 s |
| Transactions a second before and after | 2,721, 5,489 | 4,434, 4,648 |
| Reading the whole table before and after | 2.7, 3.1 s | 5.0, 2.3 s |

- All of PostgreSQL's checksums were right after, and the file system's checker found nothing.
- A file that is written to every 10 ms was refused, with a second and a half of copying for nothing. So was one of PostgreSQL's in most first
  tries, though nobody used it. `xfs_fsr` itself, twice, left that file out, and little was won.
- While the two are exchanged, about a second for 1 GB in 50,000 pieces, the file waits.
- On a full disk nothing happens: it needs room for the whole file once more, asks for it first, and leaves the file as it was.
- What shares blocks with a snapshot was left alone, so nothing is mended while there is one.

**What the user can do.** `VACUUM FULL` of the large table: 24–28 s, and then as fast as before (4,675, with 4 KiB), in 18 to 5,900
pieces. Copying the files with the database off, once for each of four hints: 4,521 to 5,910 in the second round after it, and
2,807 in one of them. That holds until the next snapshot.

**On the Intel Mac**, on the same day, in a machine of hideCore's: PostgreSQL 18, two databases of 1.9 GB on the one disk, one of them in a folder with
the hint of 4 KiB. They took turns, with 40,000 transactions and the checkpoint in a round, and Linux's cache emptied before each. Medians, with the lowest
and the highest:

| Transactions a second, with the checkpoint | As it is, 128 KiB | 4 KiB |
|---|---|---|
| With a snapshot, seven rounds | 966 (699–1,086) | 1,139 (1,051–1,205) |
| After it was deleted, five rounds | 1,301 (1,219–1,311) | 1,252 (1,211–1,375) |
| Reading the whole table, with a snapshot, and once it was deleted | 20.0, 10.6 s | 12.7, 8.8 s |
| Pieces | 187,000 | 197,000 |
| Cloning the database, twice each, with a snapshot, and once it was deleted | 7.4, 3.9; 6.6, 4.1 s | 5.5, 3.4; 5.7, 4.4 s |

- The files were in pieces before the snapshot, from the run before.
- In a shorter run before it, on new files and with half as many transactions: 2,358 and 2,298 before the snapshot, 1,335 and 1,605 in six rounds with it,
  2,016 and 1,731 in three after it was deleted. With a snapshot the small hint was ahead in each of the 13 rounds of both runs.
- So on this Mac the small hint wins about a fifth while there is a snapshot, and nothing after. The database stays at about half of what it did on new files.
- Other work went on on the Mac: compare within a row, and not with other days.

Not tried: a database with pages of another size; mending while the power goes.

## Not tried

- Apple silicon, and arm64 at all.
- A real drive that loses its cache. The third kind of cut is made up, and worse than any one drive.
