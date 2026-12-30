# 0044. A volume is copied by the guest's own tar, without an image

- **Status:** Accepted. [ADR 0051](0051-a-volume-s-snapshot-is-taken-while-its-containers-stand-still.md)
  replaces section 4.
- **Date:** 2026-12-24

## Context

To duplicate, export or import a volume, hideCore starts a container with GNU tar in it on each side
(`carry.rs`), because Docker's own way of giving out files drops extended attributes and writes the holes
of sparse files out. The image for it, a Debian of about 30 MB, comes from the network each time and goes
again after it. So nothing of this works offline, a registry's limit can stop it, and a volume of 38 bytes
takes 6 seconds.

The guest's agent already opens the folder of a volume, to show its files
([ADR 0020](0020-the-agent-reads-volumes-and-images.md)).

## Decision

### 1. The same tar, from our own system

The guest's base system gets Alpine's packages `tar` (GNU tar 1.35) and `acl-libs`: 224 KB to download and
444 KB on the disk, for each processor. It is the program that the containers run now, with the same
options. So owners, ACLs, extended attributes, holes and hard links are kept as they are today, and tar
files that hideCore wrote before are read as before. Both go into the licenses and the sources of a release
by themselves ([ADR 0025](0025-licenses-are-read-from-what-is-packaged.md)).

*Considered:* the `tar` crate, which the agent has. It does not write ACLs, attributes or holes as GNU tar
does, and we would answer for all of that ourselves. *Our own copy of a folder* (`copy.rs`), which machines
are made with: for a duplicate it could do, but one way for all three is less to be wrong in. *An image of
ours, loaded into Docker from the app:* it works offline, but shows up among the user's images and still
starts two containers.

### 2. It sees the volume and nothing else

A tar file may come from anywhere, and what reads it now is in a container. The agent gives `tar` as
little: mounts, processes and network of its own, a root with the base system read-only and the volume at `/mnt`, read-only
too when it only reads. It has the few rights over files that a container got for it: over owners, modes,
attributes and device files, and the one that `trusted.*` attributes need. What else that last one is good
for, a filter refuses, as it does sockets, more namespaces, mounts and modules. It is ended with the
connection that asked for it, and with the agent.

Compressed files are packed and unpacked by the agent, not by `tar`, which would need a second program for
that.

### 3. A volume appears when it is whole

Without a container, nothing holds a volume that is being filled, and *Delete Unused* or `docker volume
prune` could take it. So the files are first unpacked into a folder of hideCore's beside Docker's volumes,
on the same disk. Once they are written to it, a mark says that they are whole. Then Docker makes the volume,
and the agent puts the folder in the place of the empty one, in one step (`rename`, which does so only over
a folder that is empty). Until then there is no volume to see, to use or to delete, and one that fails or is
stopped leaves nothing. If the last step fails, the empty volume is deleted.

**A crash between the last two steps** leaves an empty volume with the right name, which must not pass for a
good one. So the next start of the engine finishes it, before Docker runs: the folder goes in the place of
the volume's. It does so only if all of this holds, and the disk tells each:

- the files have their mark, so they were whole;
- the volume is a plain one of Docker's `local` driver, and empty;
- it was made after the mark. Just before the mark's step the agent asked Docker, and there was none with
  that name. So it is the one that was made for these files, or one that somebody made in the same instant
  and has not used.

Any other folder that is left goes away, and no volume that is there is touched.

*Considered:* to delete the empty volume instead. It is as safe, by the same signs, and throws away files
that are whole.

### 4. A duplicate stays inside

For an export or an import, the tar goes through the connection that the app has to the agent for files.
For a duplicate, the agent leads one `tar` into the other, and tells the app how far it is.

*Since ADR 0051* the agent copies the files itself, or clones them. A volume whose files are elsewhere, on NFS
for example, is still duplicated through a container, as before this decision.

### 5. What stays as it is

- **Containers that write.** The app asks, pauses or stops them, and starts them again, through Docker as
  now. A `tar` that saw files change while it read them says so in the same words.
- **The app's side**: nothing is written to a volume that is there, and a file gets its name once it is
  whole.
- **A volume whose files are elsewhere**, such as on NFS, is there only while a container has it. For
  those the container and its image remain, on the reading side. They need the network anyway.
- **Moving from another engine** needs the image there. On hideCore's side it goes the new way. What an
  older hideCore left there of a copy that was cut short is still found by its container, and starts over.

### 6. An engine that is older than the app

The guest's protocol gets another number, so a guest of another version is never asked for this. A daemon
from before an update that still runs hangs up on what it does not know. The app then says which version
runs and which it is itself, and that hideCore has to be quit and opened again. It does not go back to the
containers: that would be two ways to keep and to try.

## What was checked

The numbers and how they were taken are in [the spike](../spikes/m9-volumes.md).

- A copy with every attribute compared, through the new way on one side and the container on the other, with
  the guest's own `tar`. Files written by the old way are read by the new one.
- A tar with absolute paths, with `..`, and with a file through a link that leads out: nothing gets there.
  What runs in `tar`'s place sees no process, no other folder that it can write to, and mounts nothing.
- A disk that is full. Stopped halfway, the app killed, the daemon gone, the engine killed: no volume, and
  nothing left after the next start. Whole files with an empty volume beside them: the volume is whole after
  the next start.
- In the box on Linux without root, on Debian 13, with no image for it in Docker.
- In the VM on an Intel Mac, also with the VM killed in the middle.
- In WSL on Windows 11, also with the engine ended in the middle.

Not yet: on Apple silicon.

## Consequences

- Copies, exports and imports work offline and start at once.
- The guest gets one more program that reads what strangers wrote. It is confined for that, and updated
  with the guest.
- A tar's options are now something that the agent and the app's older files have to agree on: they do not
  change without a test for older files.
