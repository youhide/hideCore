# 0037. A snapshot is a clone of the machine's files, on a disk that can clone

- **Status:** Accepted
- **Date:** 2026-12-23

## Context

The user wants to keep a Linux machine as it is now under a name, go back to it, and make a
second machine of it, in a moment and without paying for the space twice. Later the same for
a volume, such as a database before a migration.

A machine is a folder on the data disk ([ADR 0023](0023-linux-machines.md)), and that disk is
ext4 ([ADR 0011](0011-the-guest-system-image.md)), which cannot share blocks between files. On
Linux there is no such disk, and the folder is on whatever the user has
([ADR 0028](0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md)).

### What was tried

On a cloud VM and not on a Mac, so only the order counts. The method, the rest of the numbers
and the scripts are in [the spike](../spikes/m6-snapshots.md). What step 2 was tried with is in
[one of its own](../spikes/m9-machines-disk.md).

| | ext4, copied | XFS, each file cloned | Btrfs, a subvolume's snapshot |
|---|---|---|---|
| A machine of 1.4 GB, 32,000 files | 4.4–6.8 s | 1.3–1.6 s | 0.02 s |
| 4.8 GB, 117,000 files | 18–21 s | 5.8–6.7 s | 0.02 s |
| 20 GB, 117,000 files | 42–50 s | 6.2–6.9 s | 0.02–0.03 s |
| Space that takes at once | all of it again | 19–67 MB | none to see |
| `pgbench`, transactions a second | 5,856–6,351 | 5,794–6,110 | 2,596–2,984 |
| The same after a snapshot | has none | 3,408, then 4,205 and 5,081 | 2,434–3,025 |
| The guest's kernel grows by | | 0.50 MB | 1.15 MB |

- A copy of a machine that runs was never of one moment (0 of 8), and a PostgreSQL in it was
  broken in 3 of 26. With the machine's cgroup frozen it was of one moment in 8 of 8, and the
  database right in 26 of 26.
- The agent's own copy clones already where the file system can, without a change. Where it
  cannot, it fills the holes of sparse files.
- XFS in the guest's kernel on a virtio disk gives its space back to the host's file.

## Decision

**A snapshot is a second folder with the machine's files, made by the agent's copy, which
clones each file where the disk can. On a Mac machines get a disk of their own that can: XFS,
beside the data disk, which stays as it is.**

### 1. One way on every system

The copy asks the kernel to clone each file and copies the bytes where it refuses. So the
commands, the app and what they mean are the same everywhere, and only the time and the space
differ:

| Where the machine is | A snapshot |
|---|---|
| A Mac, on the new disk | cloned |
| A Mac, on the data disk, from before | moves to the new disk first, once (3) |
| Linux, the home on Btrfs or XFS | cloned, with nothing to install |
| Linux, the home on ext4 | copied in full |

Before a copy in full the agent adds up what it takes, and refuses one that would leave less
than 2 GB or a tenth of the disk free, whichever is less. The app and the command say the size
before they begin. The copy learns to leave holes as they are.

### 2. The new disk

- **`machines.img`, beside `data.img`,** sparse and as large as `vm.disk` allows. The daemon
  makes the empty file and attaches it at every start, since a virtio disk cannot be added to a
  VM that runs. The agent formats it when the first machine is made: who has none pays for an
  empty file, and who has one 64 MiB (128 for a disk of 256 GB).
- **The agent names every feature of the file system.** Alpine's `mkfs.xfs` turns on one by itself
  that Linux 6.18 calls experimental, and its next version may have another.
- Before it formats, it notes that on the data disk, and without that note only a blank disk is
  formatted. So what was interrupted is done again, and a disk that merely cannot be read is let be.
- It is found by a name of its own on the kernel's command line, as the data disk is, mounted at
  `/mnt/machines` with `noatime` and `discard`, trimmed once a day, and grown when the setting
  grows, by the kernel's own call and while mounted. Like the data disk, it is never made smaller.
- **After a crash the kernel replays XFS's journal as it mounts.** There is no check before,
  as there is for ext4. If it does not mount, the agent runs no repair by itself, since that
  can lose files: it starts Docker and the machines of the other disk. The app and
  `hidecore status` say which disk is broken, why, and that machines may be missing. No machine
  is made meanwhile: it could get the name of a missing one.
- **On a full disk a machine that has a snapshot can fail to write into its own files,** since a
  shared block needs room for a copy of its own. Going back and deleting a snapshot work there.
- **A database that is written to after a snapshot becomes slower, and stays so.** Each page that it changes goes
  to another place, and its files end up in tens of thousands of pieces. On the Intel Mac `pgbench` fell from about
  1,100 transactions a second to 600, also once the snapshot was deleted. Copying the database's files anew brought all of it
  back. Without a snapshot this disk is as fast as the other. The guide has to say so.
- Two disks do not share their free space inside the VM. On the Mac both are sparse, so they
  share the Mac's. A disk is not full before the Mac is, unless one alone reaches `vm.disk`.
- The base image gets `xfsprogs` and two small libraries: 1.5 MB. Alpine 3.25 has 7.3.0, as
  LGPL-2.1-or-later, and it goes through the check of
  [ADR 0025](0025-licenses-are-read-from-what-is-packaged.md) like the rest.

### 3. Who has machines already

- **Nothing is converted.** Docker's images and volumes stay where they are, and so does a
  machine until the user takes its first snapshot or makes a second one of it. New machines
  are on the new disk from the start.
- **A machine moves alone:** it is shut down, copied in full to a folder with a dot before its
  name, with its snapshots, and flushed. Then the old folder gets a name that no machine has, the new
  one gets the machine's, and only then the old one is deleted. The Mac needs room for that
  one machine twice while it lasts, which is checked before.
- **An interruption leaves one of them whole.** At the next start the machine is on the new disk, and
  the old folder is deleted, or it is not, and the old one gets its name back. There is never a
  machine on both. While the new disk does not mount nobody can tell, and the old one stays aside.
- A copy made of an older snapshot goes to the new disk by itself, and the machine stays where it is.
  So it does when it goes back.
- **An older hideCore does not know the new disk.** It would show no machines and let the user
  make others of the same names. So before the first machine is on that disk, and before the disk is formatted, the data's format goes
  up ([ADR 0022](0022-the-app-replaces-itself-whole.md)), and an older one says "update
  hideCore". Snapshots in full on the data disk change nothing for it: they are in the
  machine's folder, where it does not look, and go when it deletes the machine.

### 4. A machine that runs

- **Where the disk clones, it is frozen and not stopped:** what is not on the disk yet goes
  there, the cgroup is frozen, the files are cloned, and it goes on. It stands still for as
  long as the clones take: above, 1 to 7 s. A connection survives that; the user is told
  that it stands still.
- **Where it is copied in full, it has to be off.** Nobody wants a machine that stands still
  for most of a minute. The command and the app offer to stop it, and start it again after.
- **What it holds is what a power cut would leave** at that moment: whatever the programs had
  written, and nothing they had only in memory. A database that keeps a journal comes back from
  it. The app says "as if the power had gone", and that a machine that is off is the surest.
- Frozen by its cgroup and not by its disk: a disk that is frozen takes no clones, and would
  hold up every other machine.
- The agent thaws it whatever happens to the copy, and thaws every machine as it starts.

### 5. Going back

1. The snapshot is cloned beside the machine's files, or copied. It stays, to go back to again.
   The machine runs meanwhile: nothing is at work with a snapshot, and what goes wrong until here,
   such as a full disk, never touched it.
2. The machine is shut down.
3. The two folders are exchanged in one step, and the old files are deleted in the background, or
   become a snapshot if they are to be kept. An interruption leaves one or the other, whole.
4. The machine starts again if it ran.

Until the exchange it can be given up. Before it, the number of the old folder is written down: the
next start of the agent tells from it whether the exchange came about, and finishes the keeping.

**What goes back is the files.** Name, machine ID, host key, address and the user's choices
stay as they are now. On Linux the snapshot has to say whose the files of the machine's user
were ([ADR 0031](0031-on-linux-a-machine-has-ids-of-its-own.md)), since that may have changed
since: they are handed over again at the next start.

### 6. A second machine

| | In the new machine |
|---|---|
| Name, `/etc/hostname`, its own lines in `/etc/hosts` | new; the user's other lines stay |
| Machine ID (`/etc/machine-id`, `machine.json`) | new. The old journal stays, and `journalctl` shows only the new one |
| The host key hideCore uses for `ssh` | new, by itself: it is beside the files, and not copied |
| The distribution's `/etc/ssh/ssh_host_*` | made anew, by the machine's own `ssh-keygen -A` |
| systemd's random seed and credential secret | removed: systemd makes others |
| Address, and the range of user IDs | the next free ones. On Linux every file changes owner, which keeps its blocks shared |
| Folders of the host, ports | as in the first. A port that the first has stays with it, and the list says "taken" |
| Commands on the host | off, whatever the first may do: it is asked for by machine |
| Kept running | as the setting says, whatever was chosen for the first |
| Its snapshots | none |

It does not start by itself. **What hideCore cannot know stays the same in both:** the user's
own SSH keys and tokens, a VPN's identity, the names a database cluster gave its members. The
app says so once, where the second machine is made.

It is made of the machine as it is now, or of one of its snapshots.

### 7. The host's folders are not in it

A snapshot has the machine's own files. What a machine sees of the host is mounted, and a
snapshot of it would be a backup of the Mac. So going back does not bring back a project under
`/Users`, and may leave a machine whose packages are older than what the project expects. This
stands beside the button and in the command's answer, with the folders by name.

### 8. What the user does

```
hidecore machine snapshot ubuntu before-upgrade
hidecore machine snapshots ubuntu
hidecore machine back ubuntu before-upgrade
hidecore machine copy ubuntu second [--from before-upgrade]
hidecore machine forget ubuntu before-upgrade
```

- A name follows the rules for machines. Without one it is the date and time.
- **In the app:** a **Snapshots** section beside the machine, with name, date, and the buttons
  Go back, New machine and Delete; **Take a snapshot** above it, and in the machine's menu.
- **Before going back** both say what is lost: "Everything that changed in ubuntu since 14:05
  on 23 December is gone: files, packages, databases. Your folders on this computer stay as
  they are." The app has a box, **Keep it as it is now, too**, which takes a snapshot first. It
  is ticked where the disk clones. On the command line that is `--keep`.
- **Before a machine is deleted** the question counts its snapshots: they go with it.
- **The size** shown for a snapshot is what its files add up to, with a sentence that much of it
  is shared and that deleting one may free little. What it alone holds would take a walk through
  every block of every file.
- Nothing is taken by itself, and nothing is deleted by itself.

## The steps

1. **Machines, with the copy as it is:** snapshot, back, copy and forget, in the agent, the
   command line and the app. In a moment on Linux with Btrfs or XFS. In full elsewhere, on the
   Mac too: small machines in seconds, and twice the space, which is said.
2. **The new disk on the Mac:** the kernel's option, `xfsprogs`, the second disk, the move and
   the data's format. From then on it is in a moment there too.
3. **Volumes, by the same copy:** a snapshot of a volume and back, with the containers that use
   it paused for a clone and stopped for a copy in full. On the Mac volumes are still on ext4,
   so it is a copy. A database of 1 GB is where a machine of that size is in the table: seconds.
4. **Volumes on a disk that clones:** proposed below, and not built.

Step 1 is worth a release alone. Step 2 is what makes the promise true on a Mac, and has to be
measured there before its release: the time of a clone, `pgbench` on both disks, and what a
second disk adds to the start.

### Proposed: volumes on that disk too, later

Volumes are on ext4 on a Mac. From [the spike](../spikes/m9-machines-disk.md), on a cloud VM and with the
files in memory:

| | ext4, as it is | XFS |
|---|---|---|
| Containers stand still, a database of 2.4 GB | 0.8 s | 0.03 s |
| One of 4.3 GB | 1.4–1.5 s | 0.03 s |
| 158 MB in 40,000 small files | 0.5–0.6 s | 1.0 s |
| Space that a snapshot takes | all of it again | next to none |
| `pgbench` after a snapshot, transactions a second | 6,160–6,707 | 3,701–5,445 for the 50 s tried |

On the Intel Mac a volume of 1.4 GB took 5.5 s, 4 of them with its container still: a VM with less memory
has to read the files again.

**It is worth it for large databases, and for the space. It is not worth it yet.** So:

- **After step 2 has been in a release** and nobody lost a machine by it. A volume is where people keep
  what they cannot make again, and today a fault of the new disk costs nobody a database.
- **New installations have their volumes there from the start.** The disk is then formatted for
  everybody, with the first volume, and takes its 64 MiB.
- **Who has volumes keeps them on ext4 until they ask.** A button beside a volume's snapshots says what
  it takes: all containers stop once, all volumes are copied, with room for all of them twice, at about 1 s
  for each GB on the cloud VM. It has to be all of them: Docker refuses to delete a volume whose folder is
  mounted from elsewhere, or is a link.
- **The data's format goes up once more,** for everybody who has a volume there.
- What gets worse, and has to be said: after a snapshot a database writes at half to two thirds of its speed, and not
  only for a while (see above), on a full disk it can fail to write into its own files, and one volume that fills the disk stops the
  machines too.

Images and containers' own layers stay on ext4: nothing of ours clones them.

### Proposed: a changed page takes its own size, and no more

XFS gives a page that changes after a snapshot 128 KiB, and sets the rest aside for its neighbors. For a database,
whose pages change in any order, that is the wrong guess. The machines' disk can be formatted with 4 KiB instead: one more
option for `mkfs.xfs`, `-d cowextsize=1`, which every file has from then on. From
[the spike](../spikes/m9-machines-disk.md), on a cloud VM, PostgreSQL with 1.9 GB:

| | As it is | 4 KiB |
|---|---|---|
| Transactions a second before a snapshot | 4,843 | 4,728 |
| After it, once most pages have changed | 2,136 | 3,960 |
| After it was deleted | 2,721 | 4,434 |
| What the snapshot takes by then | 3.4 GB | 2.2 GB |
| The machine stands still for the next snapshot | 1.8 s | 2.8 s |

- **Do it, before the first release with this disk.** A disk that is formatted keeps what it has, so later there would be
  two kinds. The first minutes after a snapshot stay slow: each page still moves once.
- **First on the Intel Mac.** Nothing here says why the usual 128 KiB are slow, and the Mac's disk is a file on APFS. It can be tried in
  a machine without a new build: `xfs_io -c "cowextsize 4k" FOLDER`, on an empty folder, before the database is made
  in it. If it is no better there, this is dropped.
- **It costs** a longer stop for the next snapshot, by about half for this database, and up to twice for a file that was
  written all over. The pieces are more, not fewer, so reading a whole table stays slower than from new files.
- A larger hint was tried too, and does not help.

**No mending by the agent.** Copying a file that is in many pieces and exchanging the two while nobody writes brings all
the speed back, in 12 s for 1.9 GB. But with 4 KiB there is little left to win for writing. It
writes the whole database once more to the user's SSD, needs room for its largest file, can do nothing while there is a snapshot, and
has the agent open files that belong to a machine. Who needs it can do it better: `VACUUM FULL`, or a copy of the
files with the database off. The guide says so.

## What it needs of the shared files

**`hidecore-core/src/machine.rs`**

- `Snapshot { name, at, size }`: `at` in seconds since the epoch, `size` in bytes.
- In `Machine`: `snapshots: Vec<Snapshot>` and `clones: bool`, whether its disk can. Both with
  a default. `clones` is `false` for one that has yet to move.
- `check_snapshot_name`, the rule of `check_name` without the word `docker`.

**`hidecore-core/src/guest.rs`**, from the host, and the same in **`protocol.rs`** from clients.
The first is answered with `Progress` until `Done` or `Failed`, as `NewMachine` is:

| Message | Fields |
|---|---|
| `MachineJob::Snapshot` | `name`, `snapshot`, `stop` (may shut it down for a copy in full) |
| `MachineJob::Back` | `name`, `snapshot`, `keep: Option<String>` (what it is now becomes this snapshot) |
| `MachineJob::Copy` | `name`, `from: Option<String>`, `to`, `stop` |
| `MeasureMachine` | `name`: what a copy of it takes, and what there is |
| `ForgetSnapshot` | `name`, `snapshot` |

In a VM the agent sees how much its own disk may still take, and not how much the host's has: the
daemon says that with each job.

- The guest's protocol version goes up by one with step 1.
- With step 2, in the boot configuration: `machines_disk: Option<String>`, a device as
  `data_disk` is, `/dev/vdc` when it is there.

**`hidecore-core/src/data.rs`:** `FORMAT` 3, with step 2, marked before the first machine is on
the new disk. A Mac goes from 1 to 3.

**`hidecore-core/src/config.rs`:** nothing. `vm.disk` holds for each of the two disks, and its
text in Settings says so.

**The app:** a section in the machine's pane, two entries in its menu (**Take a Snapshot** and
**Duplicate**), and a form beside the list for each. No page of its own.

**`docs/ARCHITECTURE.md`:** the second disk under "The VM" and "Environments", with step 2.

## Alternatives considered

- **Btrfs for the machines.** Its snapshot is instant, of any size, while the machine runs, and
  was the reason to look. A database in it did less than half the work, always, for everybody
  who never takes a snapshot. And a subvolume inside a machine is an empty folder in its
  snapshot: systemd makes such by itself, and Docker's Btrfs driver would. We would have to find
  them and handle each. Seconds for a snapshot are the better price.
- **Copies on ext4 and nothing else.** It is step 1, and enough for small machines. At 20 GB it
  was 42 to 50 s and 20 GB, each time, which is not what was asked for.
- **overlayfs layers under a machine,** on the ext4 that is there. The kernel refuses the mount
  with other owners that every machine is made of, and Docker inside loses overlayfs. The first
  8 KiB written into a file of 2 GiB copied all of it, folders cannot be renamed without an
  option, and layers pile up until they are merged, which is a copy.
- **The data disk converted in place.** ext4 becomes Btrfs with
  [`btrfs-convert`](https://btrfs.readthedocs.io/en/latest/Convert.html), and nothing makes it
  XFS. It would put every image and volume at risk for a feature of machines. Not tried.
- **XFS for all of the data disk.** One disk with one free space, and volumes that clone. Who has
  data would have to copy all of it, Docker's too, with room for it twice. Two kinds of user for
  years, or a long first start: not for this. For new installations it can be asked again at
  step 4.
- **A disk image for each machine on the Mac,** cloned by APFS. Instant, and each could be ext4.
  A virtio disk is there when the VM starts or not at all, so every new machine would restart
  Docker. macOS 15 can
  [attach a USB disk](https://developer.apple.com/documentation/virtualization/vzusbcontroller/attach(device:completionhandler:))
  to a VM that runs; we support macOS 13. Not tried.
- **A copy of the whole data disk by APFS.** Going back would take every container and machine
  along.
- **Thin volumes of the device mapper,** an ext4 for each machine. The kernel grows by 0.16 MB,
  and snapshots work. The pool did not give the host its space back when volumes were deleted,
  and has a second disk of its own for what it knows, to be checked and grown.
- **Hard links to a store of files,** as backup programs do. A program that writes into a file
  changes the snapshot with it.
- **Snapshots of memory too,** the machine as it ran. That is the VM's state, with Docker's and
  every other machine's, and Intel Macs cannot save it
  ([ADR 0010](0010-memory-comes-back-by-stopping.md)).

## Consequences

- hideCore has a second file system to know, to repair and to test. The Guest workflow has to
  boot with both.
- `~/.hidecore` has two disks. `hidecore delete`, the size shown in the app and the text on
  backups have to know both.
- A database in a machine is slower for a while after a snapshot, as shared blocks are written
  to for the first time.
- Space is no longer a sum: two machines that share do not take what each one shows. The app
  says what the disk takes as a whole.
- A snapshot is on the same disk as the machine. It is no backup, and the app must not call it
  one.
- A whole machine was frozen and cloned by hideCore on Btrfs, in an emulated computer. The agent was
  killed while the machine stood still, and right after a way back had exchanged the files: the
  machine was whole and ran again each time. On a full disk (ext4) all three were refused before
  anything stopped.
- The agent's copy cloned 40,000 files in 0.8 to 1.0 s, on XFS and on Btrfs, on a cloud VM.
- On an Intel Mac (ext4, everything copied): Alpine and Ubuntu, there and back, a copy of each, and a
  copy of a snapshot. The files, their owners, hard links and holes were the same, and each copy had
  its own name and machine ID. Without room all was refused before the machine stopped. The client
  given up and the daemon killed while files were copied, and killed at five moments of a way back: the
  machine was whole each time, and nothing of the unfinished copy stayed on the disk.
- **When the power goes** XFS lost no more than ext4, in 1,800 cuts each of the VM and of macOS: every file that
  was flushed was there, every snapshot whole. In 900 where the drive also loses what it had confirmed, both
  lose files, and XFS did not mount in 4: ext4 always did.
- **The move** was tried in hideCore's guest in QEMU, on x86_64, with a real machine and with the power going
  while the files were copied and right after. The machine was there once each time, and whole.
- **On an Intel Mac,** in hideCore itself: the second disk adds nothing to the start that could be told from the
  noise. A machine from before with 1.7 GB went back to a snapshot, was given up half way through its move, lost the
  whole engine half way through the next one, and then moved in 21 s: each time it was there once, whole, and with its snapshots.
  From then on a snapshot takes 0.5 s, one of a machine with a database of 3 GB at work 2.7 s, going back 1.9 s and a second machine 1.2 s.
  What a deleted machine took was macOS's again within a minute. An older hideCore refuses the data, and with
  the disk's first block gone Docker starts, and both the list and `hidecore status` say why machines are missing.
- Not tried: Apple silicon, and arm64 at all. The conversion in place was left out on purpose: it could
  not have changed the decision.
