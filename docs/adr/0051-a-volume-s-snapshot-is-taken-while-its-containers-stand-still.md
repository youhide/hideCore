# 0051. A volume's snapshot is taken while its containers stand still

- **Status:** Accepted (2026-12-30). Steps 1 to 3 are written.
- **Date:** 2026-12-30

## Context

The user wants to keep a volume as it is before a migration of its database, go back to it, and
make a second volume of it. Machines have that ([ADR 0037](0037-a-snapshot-is-a-clone-of-the-machine-s-files.md)),
whose third step says "volumes, by the same copy". A volume differs from a machine in what matters here:

- Several containers may write to it, and Docker starts and stops them, not hideCore.
- Its files are in a folder of Docker's, and `docker volume rm` or `docker compose down -v` deletes it
  without asking us.
- Its files are only half of a database. The other half is the program, which is in an image.

What was tried for this is in [the spike](../spikes/m9-volume-snapshots.md).

## Decision

**A snapshot of a volume is a second folder with its files, beside Docker's, made by the copy that
machines have. The containers that write to the volume are paused for it. To go back, every container
that has the volume is stopped, and started again after.**

### 1. Containers that write to it

| | What happens | Is the user asked? |
|---|---|---|
| Nothing that runs can write to it | nothing | no |
| The disk clones | they are paused | no: a sentence says so |
| It is copied in full, up to 1 GB | they are paused | no: a sentence says so |
| It is copied in full, and is larger | they are stopped, or paused | yes. **Stop and Start Again** is the default |

- **What takes long comes before the pause, or after it.** While they still run, what they wrote goes to
  the disk, and where the disk does not clone the files are read once, if there is memory for them. Then all
  are paused, the files are copied, and they go on. A paused container keeps its memory and its
  connections. The copy goes to the disk after that, and only then is there a snapshot.
- **Not as they run.** The app's Duplicate offered that. Neither a snapshot nor a
  copy does: a copy of files that change is
  of no single moment, and in the spike of machines a database was broken in 3 of 26.
- **1 GB is about a second, and some seconds at worst.** On the Intel Mac, which was busy, 988 MB in 3,004
  files took 0.9 to 1.1 s with the files in memory, and 4.7 to 7.6 s from the disk. A client that waits that
  long goes on. After 45 s of pause `pgbench` went on without an error, but Docker had called the container
  unhealthy, and an application may have given up.
- **No pause is longer than 30 s.** A copy that is not done by then is given up, the containers go on, and
  the message says so and names `--stop`. It holds for `--pause` on a large volume, too: where the size alone
  says that it cannot be done in that time, at 130 MB a second, that is said before anything is paused.
- **Who starts to write in the middle** spoils it, also one that has ended again. The agent follows what
  Docker says about the volume meanwhile, and looks again before the containers go on: if another one could
  write to it, the snapshot is given up, and the message names it.
- **`--stop` stops them whatever the size,** for who wants the files of a program that has ended.
- A container that Docker deletes when it stops (`--rm`) can be paused only.

**What this is worth for PostgreSQL.** The copy is what a power cut would leave at that moment, and a
little better, since what the kernel had yet to write is in it:

| It guarantees | It does not |
|---|---|
| The database starts, after replaying its journal | Tables that are `UNLOGGED`: PostgreSQL empties them after every crash. With `--stop` they stay |
| All that a client was told is committed is there | Commits with `synchronous_commit = off`, of the last moments |
| Nothing of a transaction that was not committed | **A database that is in more than one volume**: its journal or a tablespace elsewhere |
| | Another major version of PostgreSQL, which does not open the files |

The same holds for whatever keeps a journal, as InnoDB and SQLite do. What a program has only in memory is
not in the files: Redis has what it last saved.

**More than one volume** is the one that can hurt: with its journal in a second volume, and only the first
one taken back, PostgreSQL did not start. So if a container that writes to this volume can write to others,
the app and the command name them: "db also writes to shop_journal, which is not in this snapshot." All the
volumes of a project at one moment is a step of its own (step 4).

### 2. Who does it

**The agent, from beginning to end,** through Docker, as for machines. Today the app pauses and stops
containers for a Duplicate, and they stay so if the app is closed. Here it may be closed, and what was
asked for goes on or is given up as with a machine.

Before the agent stops anything it writes down what. If the engine ends in the middle, its next start has
those containers run again. Nothing that is paused outlives the engine.

**The engine stays up for it.** It does not go to sleep, nor pause, until the containers run again, also
when whoever asked has left. An engine that ran only for them comes back after a crash, as for all that ran
([ADR 0010](0010-memory-comes-back-by-stopping.md)). When hideCore quits, the agent gives the copy up at
once: the containers that are off are started by the next start.

### 3. Where it is, and what it costs

On the disk that Docker's volumes are on, in a folder of hideCore's, one for each volume's name:

```
volume-snapshots/shop_db/snapshots/before-migration/root/
                                                    snapshot.json
```

| The disk | It takes at once | Later |
|---|---|---|
| ext4: every Mac, Windows, and most of Linux | all of it again | no more |
| Btrfs or XFS, on Linux | next to nothing | what changes in the volume |

- **Said before it begins:** what the volume's files take, whether that is needed again, and what is free:
  "This takes 640 MB. 41 GB are free." or "This takes little now, and grows as shop_db changes."
- **Refused before anything is paused** if less than 2 GB or a tenth of the disk would stay free, whichever is
  less. On a Mac and on Windows the host's free space counts too. It is the machines' rule and code.
- **Files that are excluded from copy-on-write** (`chattr +C`, on Btrfs) could not be cloned, and were copied
  in full while everything stood still. The copy learns to set that on the new file first. Machines gain by
  it too.
- The Mac's disk that clones (ADR 0037, step 2) changes nothing here. Volumes stay where they are.

### 4. Going back

1. The snapshot is copied beside the volume, or cloned. The containers run meanwhile, and until here
   nothing has touched them.
2. **Every container that has the volume is stopped,** also one that only reads it, or is paused: a
   container that had been paused went on with the old files after the exchange, unseen by all.
3. The two folders are exchanged in one step, and the old files go away, or become a snapshot.
4. They start again, in the order in which they were made. One that did not run stays off.

- **Asked before, with the names:** "db and web stop for this, and start again. Everything that changed in
  shop_db since 14:05 on 30 December is gone." With **Keep it as it is now, too**, as for machines. Here it is
  ticked whenever there is room, since a volume is mostly small.
- **A container with `--rm` would not come back.** So it is not begun, and the message names it.
- One that Docker starts in the short time between the stop and the exchange would have the old files. The
  agent looks once more after it, and starts such a one again.
- **It is the volume that goes back, and not the image.** If a container uses another image than when the
  snapshot was taken, the question says both: "db ran postgres:17 then, and runs postgres:18 now."
- **It may be a volume of the same name, and not the same volume.** Each snapshot says when its volume was
  made, and for which project of Compose. If either is not what the volume of today has, it is said before.

### 5. Volumes of other kinds

- **Of another driver, or of `local` with a device** (NFS, a folder, tmpfs): the files are there only while a
  container has them, or on another computer. There is no snapshot. The app does not offer it, and the command
  says so and names Export, which works for these.
- **The cluster's** are not Docker's volumes, and are not in it.
- **On a remote engine** there is none: no agent of ours is there.

### 6. What is kept with it

- **Files:** owners, modes, times, extended attributes, access lists, capabilities, hard links, symbolic
  links, pipes and holes, by the copy that machines have. Its tests hold for it.
- **Device files:** the copy leaves them out, since a machine has no right to any. For a volume it makes them, as `tar`
  does for a Duplicate. Where the system does not let it, as on Linux without root, the result says how many
  are missing, and does not keep quiet about it.
- **Labels** are written down with the snapshot. Docker cannot change those of a volume that is there, so
  going back leaves them. A second volume gets them without those of Compose, as a Duplicate does: it
  belongs to no project.

### 7. When the volume is deleted, its snapshots stay

This is not as with machines, whose snapshots go with them. hideCore itself deletes a machine, and says so before.
A volume goes with a `docker compose down -v`, and that accident is what a snapshot is for.

- **A snapshot belongs to the volume's name.** If Compose makes the volume again, its snapshots are there.
- **`back` makes a volume that is gone again,** with all the labels it had, so that Compose takes it for its own.
- **They must not be forgotten either:** Volumes shows such a name as "Deleted, 2 snapshots", with what they take,
  when each was taken, and when its volume was made. The sizes that the app and `hidecore status` show count
  them, `hidecore delete` names them, and *Delete Unused* says that they stay. When the app deletes a volume, it asks: **Delete its 2 snapshots, too**,
  not ticked.
- Nothing is taken by itself, and nothing is deleted by itself.

### 8. Being ended in the middle

As for machines, and by the same code (`snapshots.rs`), which learns that the files and the snapshots may be
in two places:

| Ended | After the next start |
|---|---|
| While it is copied | no snapshot, and nothing left of it |
| Before the exchange | the volume as it was |
| After it | the volume as in the snapshot. What was to be kept becomes its snapshot |

This is seen to before Docker starts. The client that goes away, and Cancel, give it up
until the snapshot or the second volume is in its place, and going back until the exchange.
The test that ends the agent at every step runs for volumes, too.

### 9. The words

The same as for machines, one for one:

```
hidecore volume snapshot shop_db before-migration   [--stop | --pause]
hidecore volume snapshots [shop_db]
hidecore volume back shop_db before-migration       [--keep]
hidecore volume copy shop_db second                 [--from before-migration | --stop | --pause]
hidecore volume forget shop_db before-migration
```

`snapshots` without a name lists all, with those of deleted volumes. Where nobody can be asked, a volume of more
than 1 GB that is in use needs `--stop` or `--pause`.

**In the app:** a **Snapshots** section in the volume's pane, with **Go Back…**, **New Volume…** and **Delete…**;
**Take a Snapshot…** in its menu. The sentences and the forms are those of machines, with another noun.

- The size that the page shows for a volume counts its snapshots. The pane has both: "151 MB, and 654 MB in 4
  snapshots".
- Where a sentence says that a container stands still, the app asks for `--pause`, also for a small volume: it may
  have grown past 1 GB since the form looked.
- The engine is asked for snapshots only while it runs. Looking at the page does not wake it.

## The steps

1. **The agent:** `snapshots.rs` and `jobs.rs` for both kinds, the containers, and the start after a crash.
   The guest's protocol gets another number.
2. **The daemon and the command line.** Worth a release alone.
3. **The app.** Its Duplicate goes the same way as `copy`: a clone where the disk can, and the containers go on
   if the app ends in the middle, which gives the copy up. That replaces section 4 of [ADR 0044](0044-a-volume-is-copied-by-the-guest-s-own-tar.md). `tar` stays for
   what leaves hideCore or comes in.
4. **A project's volumes at one moment,** under one name, and back together. Only if somebody needs it.

## Alternatives considered

- **To ask every time what the containers do,** as Duplicate did. For a database of 60 MB the question takes
  longer than the pause, and one of its answers makes a copy that may be broken.
- **To stop them always.** It is the cleanest, and what a full copy of a machine does. But it ends every
  connection, takes up to ten seconds for each container that does not listen, and is not needed: 5 of 5
  paused copies were right, with every commit.
- **`pg_dump`, or a database's own backup.** It survives a new major version, which this does not. It needs
  to know each database and its password, and takes longer to go back. The guide should name it for that.
- **A first copy as they run, and a pause only for what changed since.** It would make the pause short on
  ext4 too. Twice the copying, and it rests on the times of files. If 1 GB turns out to be too low for
  people, this comes next.
- **Snapshots that go with their volume,** as with machines. It is simpler, and loses them when they are
  needed.
- **Snapshots as Docker volumes,** with a label. `docker volume prune -a` would take them, and Compose and every
  list would show them.
- **The guest's `tar`,** which copied volumes until now. It cannot clone, and has nothing for the exchange.

## Consequences

- hideCore stops and starts the user's containers by itself, with their names said before.
- On a Mac a snapshot takes its volume's size again. Ten of a database of 5 GB are 50 GB, which the app has to show.
- Space can be held by something that `docker system df` does not know.
- It is on the same disk as the volume. It is no backup, and the app must not call it one.
- Tried on Linux, with PostgreSQL 18 through hideCore and the engine killed at every step, and on an Intel
  Mac ([the spike](../spikes/m9-volume-snapshots.md)). Tried on Windows with PostgreSQL too, also
  cancelled at every step. Not tried yet: other databases.
