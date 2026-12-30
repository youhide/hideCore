# M6 spike: snapshots and clones of machines

What [ADR 0037](../adr/0037-a-snapshot-is-a-clone-of-the-machine-s-files.md) rests on.

- **Date:** 2026-12-23
- **Machine:** a cloud VM with 4 processors and 16 GB, x86_64, Linux 6.18.44, no KVM.
  Its disk is ext4 on a virtual drive. **None of this is a Mac's time:** what counts is
  the order between the candidates.
- **Disks:** each file system in a sparse file on that disk, through a loop device with
  direct I/O, mounted with `noatime` and discard. The tools were Ubuntu 24.04's:
  `xfsprogs` 6.6.0, `btrfs-progs` 6.6.3, `e2fsprogs` 1.47.0. PostgreSQL 16.
- **Scripts and raw output:** [`snapshots/`](snapshots/). They need root and a `WORK`
  folder with some 45 GB of room.

## What a copy costs

`copies.sh`. The machine is Ubuntu 26.04 made with hideCore's own script, with compilers,
Node, Python and PostgreSQL; then with 3.3 GB of tools; then with 15 files of 1 GiB of
random bytes. Three times each, in turns but for the 20 GB, with nothing cached, until all
of it was on the disk.

| Machine | ext4, plain copy | XFS, each file cloned | Btrfs, each file cloned | Btrfs, snapshot of a subvolume |
|---|---|---|---|---|
| 1.4 GB, 32,000 files | 4.4–6.8 s, 1.4 GB | 1.3–1.6 s, 19 MB | 1.3–1.4 s, 51 MB | 0.01–0.02 s |
| 4.8 GB, 117,000 files | 18–21 s, 4.8 GB | 5.8–6.7 s, 67 MB | 4.8–5.3 s, 204–209 MB | 0.02 s |
| 20 GB, 117,000 files | 42–50 s, 20 GB | 6.2–6.9 s, 67 MB | 6.5–6.6 s, 201–205 MB | 0.02–0.03 s |

- Cloning takes its time by the number of files, not by their size.
- The clones were made by the agent's own `copy::tree`, as it is today: the standard
  library's copy asks the kernel, which clones where the file system can.
- On ext4 that same function fills holes: 200 MiB of data with 924 MiB of holes became
  1,124 MiB. On XFS and Btrfs the holes stay.
- Symlinks out of the tree were small files in these trees, which changes nothing here.

## What a database costs

`database.sh`: `pgbench`, 8 clients, 10 s, three rounds in turns; transactions a second.

| | ext4 | XFS | Btrfs |
|---|---|---|---|
| Before | 5,856–6,351 | 5,794–6,110 | 2,596–2,984 |
| After a snapshot, first round | 5,966 (it has none) | 3,408 | 3,025 |
| Second and third | 6,373, 6,160 | 4,205, 5,081 | 2,631, 2,434 |

XFS pays when a shared block is first written to, and gets over it. Btrfs always pays.

## What a snapshot holds of a database that is writing

`running.sh`: PostgreSQL under `pgbench` in a cgroup, its folder copied. Each copy was
started, and its sums, tables and indexes checked. In some of the rounds a second program
counted in two files, one after the other: a copy made at one moment has them at most one
apart.

| | The database is right | Of one moment |
|---|---|---|
| ext4, copied as it runs | 10 of 10 | 0 of 4 |
| XFS, copied as it runs | 7 of 10 | 0 of 4 |
| Btrfs, copied as it runs | 6 of 6 | not tried |
| Any of them, with the cgroup frozen | 26 of 26 | 8 of 8 (ext4 and XFS) |
| Btrfs, snapshot of a subvolume as it runs | 6 of 6 | not tried |

About 1 GB in 1,030 files was held frozen for 0.8–2.5 s on XFS, 0.3–0.4 s on ext4 and
0.1–0.5 s on Btrfs, after a `syncfs`. On ext4 that is a copy into memory, whose writing
comes after; and XFS had a database that was cloned again and again. So this row does not
compare them.

## Yes or no

`trees.sh`, `overlay.sh`:

| | ext4 | XFS | Btrfs | overlayfs on ext4 |
|---|---|---|---|---|
| The mount with other owners that a machine has | yes | yes | yes | **no** |
| overlayfs in it, as Docker in a machine wants | yes | yes | yes | **no** |
| A new, empty one on the host | 1 MiB | 64 MiB (128 at 256 GB) | 4 MiB | |
| Space back on the host after deleting | yes | yes | yes, some seconds later | |

- **overlayfs:** renaming a folder from below fails (`EXDEV`) unless `redirect_dir` is on,
  and files with two names come apart unless `index` is. File handles are refused. The
  first 8 KiB written into a file of 2 GiB copy all of it: 2.2–2.3 s and 2 GiB. Looking for
  10,000 names that are not there took 0.05 s with one layer above, and 1.5 s with 100.
  Watches and files that were open already did work.
- **Btrfs:** a subvolume inside the machine is an empty folder in its snapshot, and
  `systemd-tmpfiles` makes such subvolumes by itself in a machine that is one. An
  ordinary user's namespace may make them and take snapshots; a read-only snapshot could
  not be deleted there with `rm -rf`.

## The guest's kernel

`kernel.sh` builds 6.18.70 with the guest's configuration and patches, for x86_64:

| | bzImage | More |
|---|---|---|
| As it is | 6.93 MB | |
| With XFS | 7.43 MB | 0.50 MB |
| With Btrfs | 8.08 MB | 1.15 MB |
| With thin provisioning | 7.09 MB | 0.16 MB |

`guest.sh` ran the guest in QEMU, emulated:

- **XFS on a virtio disk:** clones work, and the host's file shrinks: 264 MiB with 200 MiB
  of data, 314 with a snapshot and 50 MiB changed, 64 again with both deleted.
- **ext4 on a thin volume:** the snapshot works. Deleting both volumes gave the host
  nothing back (314 MiB before and after): the pool keeps that to itself.
- **The guest of `main` with an XFS disk as its data disk** says "the data disk has errors
  e2fsck cannot repair on its own", starts neither Docker nor machines, and does not write
  to the disk.

## Not tried

A Mac: its times, `fsync` through Virtualization.framework, two data disks. arm64. A
running hideCore, and a whole machine with systemd frozen and cloned. ZFS and bcachefs.
Converting a disk in place, since Btrfs, the only one that offers it, was out by then.
XFS after a crash and on a full disk, with the tools that Alpine has, was tried
[later](m9-machines-disk.md).
