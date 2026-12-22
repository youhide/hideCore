# 0024. On a share the owner is whoever asks, by a patch to the guest's kernel

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

Virtualization.framework serves the shared folders as the user who runs
hideCore. It answers every request with the caller as the file's owner, so a
container's user, whatever its number, finds the project its own, and what it
creates belongs to the user on the Mac. That is what people expect of a bind
mount on a Mac.

The guest's kernel does not know it. It keeps the answer for about a second,
as it would any file's owner, gives it to the next caller too, and checks
permissions against it. Measured on the Intel Mac (macOS 15.7):

- after root has looked at a file, user 1000 sees root as its owner; two users
  reading the same file at once each saw the other as the owner a good part of
  the time;
- a `chmod` by the user who made the file then fails with `EPERM`. hideCore
  causes that itself: for a file event ([ADR 0015](0015-file-events-reach-containers.md))
  the agent, which is root, looks at the file a moment after it was written;
- so `git init` as user 1000 in a shared folder failed 22 times in 40.

Raising the events as the container's own user would hide the most frequent
case only: a container with processes of two users, two containers on one
folder, and a Linux machine with its user, its root and its services would
still trip over each other.

virtio-fs has no option for this. It always checks permissions in the guest
(`default_permissions`), and no cache time would do: the answer is wrong for
the next caller however short it is kept.

## Decision

1. The guest's kernel gets a small patch
   (`guest/kernel/patches/0001-virtiofs-caller-owns.patch`): a mount option of
   virtio-fs, `caller_owns`. With it `stat` always gives the caller as the
   owner, and the guest leaves permissions to the server, as FUSE does
   without `default_permissions`. The rest of the cache stays as it is.
2. The agent mounts the host's folders with it, and with `nosuid` and
   `nodev`: a set-user-ID program would run as whoever the cache holds as its
   owner.
3. `guest/build-kernel.sh` applies every patch of that folder, in order and
   without fuzz: one that no longer fits a new kernel stops the build. Each
   says what it is for. A patch goes in only when nothing outside the kernel
   can do the job.

## Consequences

Measured on the Intel Mac, with users 0, 501, 1000 and 1048576:

- `git init` works 40 times in 40 for each of 0, 501 and 1000. As user 1000,
  ten rounds of commits, `git gc` and a clone all pass while root lists the
  same folder without a pause.
- Two users in a loop on one file each see themselves as its owner, 3000
  times in 3000.
- `chown` succeeds for every user and changes nothing on the Mac, so images
  that prepare their folder at the start work: PostgreSQL keeps its data in a
  shared folder.
- What the server refuses stays refused, to root too: writing a file of mode
  `0444`. A script without its executable bit does not run.

- The patch has to be carried to every kernel. It touches 20 lines in one
  driver, in places that have not moved in years; the alternative was a bug
  that nobody could have explained to a user.
- File modes separate nobody on a share: every process in the VM reads what
  the user can read on the Mac, a file of mode `0600` too. It was so before;
  what keeps a container from a folder is not mounting it.
- The option is right only for a server that works this way. One that keeps
  real owners, as virtiofsd on Linux can, is mounted without it.
