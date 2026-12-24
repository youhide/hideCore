# 0044. A volume is copied by the guest's own tar, without an image

- **Status:** Proposed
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
little: mounts, processes and network of its own, a root with the base system read-only and the volume at
`/volume`, read-only too when it only reads. It has the few rights over files that a container gets for it
today. It is ended with the connection that asked for it.

### 3. A volume appears when it is whole

Without a container, nothing holds a volume that is being filled, and *Delete Unused* or `docker volume
prune` could take it. So the files are first unpacked into a folder of hideCore's beside Docker's volumes,
on the same disk. Then Docker makes the volume, and the agent puts that folder in the place of the empty
one, in one step (`renameat2` with `RENAME_EXCHANGE`). Until then there is no volume to see, to use or to
delete, and one that fails or is stopped leaves nothing. What a crash leaves in that folder goes at the
next start of the engine.

A crash between the last two steps leaves an empty volume with the right name. They follow each other at
once, and the job does not say that it is done.

### 4. A duplicate stays inside

For an export or an import, the tar goes through the connection that the app has to the agent for files.
For a duplicate, the agent leads one `tar` into the other, and tells the app how far it is.

### 5. What stays as it is

- **Containers that write.** The app asks, pauses or stops them, and starts them again, through Docker as
  now. A `tar` that saw files change while it read them says so in the same words.
- **The app's side**: nothing is written to a volume that is there, and a file gets its name once it is
  whole.
- **A volume whose files are elsewhere**, such as on NFS, is there only while a container has it. For
  those the container and its image remain, on the reading side. They need the network anyway.
- **Moving from another engine** needs the image there. On hideCore's side it goes the new way.

## What is to be checked

- The files' tests of today, which compare every attribute, on the new way: a tar of the old way read by
  the new one, and the other way around.
- A tar with paths and links that lead outside, and one that fills the disk.
- Stopped halfway, on each side, and the agent killed: nothing is left after the next start.
- In the VM, in the box on Linux, where the agent is root only among its own IDs, and in WSL.
- Offline. And how long 38 bytes, 1 GB in one file and 100,000 small files take, before and after.

## Consequences

- Copies, exports and imports work offline and start at once.
- The guest gets one more program that reads what strangers wrote. It is confined for that, and updated
  with the guest.
- A tar's options are now something that the agent and the app's older files have to agree on: they do not
  change without a test for older files.
