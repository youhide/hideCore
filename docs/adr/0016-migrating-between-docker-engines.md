# 0016. Migrating copies between two Docker APIs, volumes through GNU tar

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

`hidecore migrate` brings the images and volumes of another engine into
hideCore without changing the source
([ADR 0007](0007-coexist-with-other-engines.md)). Each engine keeps its data
in a disk image of its own format, inside its own VM; the one thing they all
offer is the Docker API.

Images have calls made for this (`docker save` and `docker load`). Volumes do
not. The nearest one, the archive API behind `docker cp`, loses data: it
drops extended attributes other than file capabilities, and writes the holes
of sparse files out. A volume taking 12 kB of disk, with a sparse file in it,
came out as 209 MB.

## Decision

A client of both engines' sockets streams from one to the other: `hidecore
migrate` and the app's welcome, through the same code in `hidecore-client`.
It first plans, which changes nothing, and then copies what the plan says. Nothing is written to the Mac in between.

- **Images** go through `/images/get` and `/images/load`, one image at a time
  with all its tags. An image the target has is skipped; its ID differs
  between Docker's two image stores, so its layers and configuration decide.
- **Volumes** go from GNU `tar` in a container on the source, with the volume
  mounted read-only, to GNU `tar` in a container on the target. Both run
  Debian's slim image, pinned by digest, from Docker Hub or two mirrors of
  it, without a network. An image that was pulled for this is removed at the
  end.
- **Nothing in the target is overwritten.** A tag or a volume name that
  exists there stays as it is, and the summary says so.
- **An unfinished volume is marked by the container that writes it**, which
  carries a label and exists before the volume does: creating it creates the
  volume. It is removed once the volume is whole. The next run finds what an
  interrupted one left, empties that volume and copies it again.
- **Stopping leaves no half copy.** What was being copied fails and goes
  away, what was whole stays, and the next run copies the rest.
- The API is asked for at version 1.51 at most, by a small client of our own,
  so that old and new engines answer in the same shape.

## Alternatives considered

- **The archive API:** no helper image, but it loses attributes and holes.
- **A static helper of our own:** no pull, but a Linux binary for each
  architecture in the app, for a command most people run once, to do what
  `tar` does.
- **`bollard`, as in the guest:** its types follow the newest API only
  (volume sizes are missing from engines older than 1.52), and it brings an
  asynchronous runtime into a command line that needs none.
- **A state file on the Mac:** it can disagree with the engine. The marker
  is in the engine, next to what it describes.
- **Reading the other engine's disk image:** fast, and tied to private
  formats that change without notice.

## Consequences

- Any Docker context works as a source, not only the engines hideCore knows by
  name. The app offers those it finds, without asking them anything: a
  question would wake one that sleeps.
- How much room a copy needs is known only as a ceiling, since images share
  layers. The app shows it next to what the disk has free.
- Closing the app during a copy is an interruption like any other.
- Kept in volumes: names, labels, options, owners, modes, times, symbolic
  and hard links, devices, ACLs, extended attributes and holes. Sockets are
  not files to copy, and are left out.
- An image keeps its digest when the source uses the containerd image store.
  The older store does not keep the manifest, so the copy gets a new digest.
  Images without a tag, including those pulled only by digest, are not
  copied: loading them leaves them nameless.
- Copying a volume that is in use can catch a write halfway. The command
  warns first, and a copy whose files visibly changed fails.
- A volume defined by options that mount something (NFS, a bind, tmpfs) is
  defined again, without copying files. Volumes of other drivers are not
  copied.
- The first volume needs the network, for about 30 MB on each side. An
  interrupted run can leave the helper image in both engines, and later
  runs then treat it as the user's.
- Deleting a failed copy takes two calls, the container and then the volume.
  Being killed exactly between them leaves a partial volume without its
  mark.
