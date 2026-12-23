# 0020. The guest's agent reads the files of volumes and images

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

The app shows what is in a volume or an image as files: folders, sizes, times,
the text of a file, and a copy saved to the host. Docker has no call for it.
It reads files only out of a container (`/containers/{id}/archive`), and an
image only as a whole (`docker save`).

Looking must neither wake the VM nor keep it up
([ADR 0018](0018-the-app-looks-without-touching.md)), must be right while
containers write to the volume, and must leave nothing behind when the app or
the connection dies.

## Decision

1. **The agent in the guest reads the files itself.** The control API has a
   `files` request with a volume or an image. The daemon turns that connection
   into a stream to the agent and from then on only passes bytes, with
   `hidecore-stream`'s flow control
   ([ADR 0019](0019-every-stream-has-its-own-flow-control.md)). It is refused
   while the VM does not run, and does not count as use, like
   `docker-watch.sock`. The app opens one for each folder or file it shows,
   and closes it after: nothing is held while the user looks. Saving a copy is
   something the user asked for, so its request says `wake`: it starts the VM
   and counts as use until the end.
2. **A volume** is opened where Docker says it is, as the docker environment
   sees it, so what containers write shows at once: it is the same kernel and
   the same page cache. A volume that Docker mounts only for its containers
   (NFS, tmpfs) says so while none runs, and does not pass for an empty one.
3. **An image** is a read-only view of its last layer, asked of the engine's
   containerd, and an overlay of the folders it names. The overlay is a mount
   that is attached nowhere: it goes with its file descriptor. The view keeps
   the layers from being deleted meanwhile. It belongs to a lease that expires
   by itself after a day, should the agent not get to remove it.
4. **The kernel keeps every path inside**, with `openat2`. In an image an
   absolute symlink starts at the image's root, as in a container. In a volume,
   whose root is somewhere else in each container, a symlink that leads out is
   shown and not followed. Only regular files are ever opened for reading:
   a FIFO would block, and a device is not the volume's.
   A container's own files (added in M9) are read as its first process sees them, through
   `/proc`, and while none runs as its layers have them, in such an overlay with what it
   wrote on top. What is mounted in it is not followed: its volumes have a place of their
   own, and reading in its `/proc` might never end.
5. **A copy is a list of items and their bytes**, not an archive. Symlinks are
   copied as symlinks. The client writes only below a folder it has just made,
   and only into folders of the same copy, so neither names nor symlinks can
   lead it elsewhere. Given up or failed, nothing of it stays. FIFOs, sockets and devices are left out, and counted.

## Alternatives considered

- **A helper container** that mounts the volume, read through `archive`. It
  has to be created, so it goes through `docker.sock`: it wakes the VM and
  counts as use. It needs an image to be there, shows in `docker ps -a`, and
  keeps the volume from being deleted. If the app dies it stays. `archive` also
  sends a folder with everything below it, only to list it.
- **`archive` on a container that already uses the volume:** no help for a
  volume without one, nor for listing.
- **`docker save` for images:** all the layers, to see one folder.
- **Mounting the overlay somewhere:** one more thing to clean up, and to be in
  the way when the VM stops.
- **Tar for the copies:** a library at both ends to write and to distrust what
  both ends already say in their own messages.

## Consequences

- The guest's agent speaks to containerd, over gRPC as the client does to
  BuildKit: `hidecore-grpc` is the part they share.
- An image whose layers are not unpacked for this machine cannot be opened, and
  says so.
- Reading only. Writing would need the user's word for each change, and a
  volume in use has an owner already.
- The agent's side is a library too, so that it is tested on Linux against a
  real Docker, without a VM.
- Guest and daemon must speak the same requests: protocol 7.

## Later: the files of Linux machines

Since 2026-12-23 a machine ([ADR 0023](0023-linux-machines.md)) is one more place to look
into, with the same requests. The agent opens the folder with its files on the data disk,
whether the machine runs or not, and asks Docker for nothing. As in an image, an absolute
symlink starts at the machine's root. What the machine mounts is not in that folder: the
host's folders that it sees show empty, and the user has those already. Protocol 16.
