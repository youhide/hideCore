# 0015. File events reach containers through the guest's own kernel

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

Hot reload depends on file watchers in containers (Node's `fs.watch` and
chokidar, Vite, webpack, nodemon, Rust's `notify`, Python's watchdog, Go's
fsnotify) seeing the edits made on the Mac. They use inotify, which reports
what goes through the guest's own kernel. An edit on the Mac reaches the
guest through virtio-fs as new content on the next read, but no inotify event
is ever raised for it: Linux has no call to raise one by hand, and the
virtio-fs server in Virtualization.framework does not notify the guest.

A change must therefore be made to go through the guest's kernel. Every
operation on a virtio-fs file also reaches the Mac, so it must change nothing
there that matters, never race an edit, and not come back as a new event in a
loop. The candidates on the guest's side:

- rewriting a file, truncating it to its size, or setting its times: each
  can lose or undo an edit made on the Mac at the same moment;
- opening for writing and closing: raises only `IN_CLOSE_WRITE`, which
  libuv (Node) does not watch;
- `chmod` to the mode the file already has: raises `IN_ATTRIB`, which every
  watcher above asks for, changes nothing on the Mac but the file's change
  time, and cannot undo an edit;
- a kernel module or patch: no modules in the guest, and a patch to carry
  forever.

## Decision

1. **What is watched:** the guest's feed (`AgentMessage::Containers`) lists
   the host folders and files the running containers bind-mount, within the
   shares. The daemon watches exactly those on the Mac, with FSEvents through
   the `notify` crate (CC0, also inotify on Linux and the Windows API, for M7
   and M8), and nothing else: the rest of the home stays out. A Linux machine
   has the whole home: of it, the feed lists the folders that a program in the
   machine watches, and only what is directly in them is passed on
   ([ADR 0023](0023-linux-machines.md)).
2. **Batches:** the daemon gathers the changed paths for 20 ms, maps them
   back to the paths the containers mounted (`/tmp/x` rather than
   `/private/tmp/x`, a symlinked folder rather than its target), and sends
   them to the agent (`HostMessage::FileChanges`). A change counts as use: it
   resumes a frozen VM, and never boots a stopped one.
3. **Raising the event:** the agent resolves each path where the guest system
   has the Mac's folders (`/mnt/host` with `openat2` and `RESOLVE_IN_ROOT`), so
   symlinks lead where they do on the Mac. The inode is the one the container's
   bind mount has, since both are the same file system. It then sets
   the file's mode to the mode it has: the guest's kernel raises `IN_ATTRIB`
   for the file and for its folder's watchers. A path that no longer exists
   (removed, or the old name of a rename) raises it on its folder instead,
   which makes watchers read the folder again. First it has the kernel ask the
   Mac for the name anew: for a second FUSE goes by the last answer, and of a
   file replaced twice in that time (an editor saves, then a formatter) the
   watcher would read the one before.
4. **No loops:** the `chmod` changes the file's change time on the Mac, and
   FSEvents reports it back. Its flags do not tell that echo from an edit:
   they add up over a file's recent history. The daemon therefore keeps what
   each path was like when it was sent (modification time, size, inode, mode)
   and drops an event that finds it the same.
5. **Files mounted by themselves:** a mount holds the file, not its name. When
   the Mac puts another in its place (an atomic save, `git checkout`), Apple's
   server opens the new one but goes on telling the old one's size: a program
   read it cut off, and one that appended wrote over what was there. So when
   such a file changes, the agent enters the mount namespace of each container
   that has it, puts a mount of the new file below the old one, with the same
   limits, and takes the old one off: the path is never empty. Then it raises the
   event on the old file too, which is the one a program watches. This is more
   than Docker does on Linux, where the container keeps the old file until it
   starts again. Folders are left alone: other mounts may be in them.

## Consequences

Measured on the Intel Mac, with Node's `fs.watch`, chokidar and
`inotifywait` in containers:

- An edit reaches the watcher about 40 ms after it is made on the Mac, 20 ms
  of it the gathering; about 50 ms when it finds the VM frozen. Paths through
  a symlink, in `/tmp`, single mounted files and saves by rename all work.
- Hot reload works with no polling to turn on. chokidar reports edits, new
  and removed files and folders, and renames as they are.
- A watcher sees `IN_ATTRIB` where a native edit raises `IN_MODIFY`. **A
  removal has no event of its own:** the folder gets `IN_ATTRIB`, which
  chokidar answers by reading it again, while a bare `fs.watch`, or a tool
  waiting for `IN_DELETE` or `IN_CREATE`, sees nothing. Raising those would
  mean creating and deleting files on the Mac behind the user's back.
- A file a container writes raises its own events in the guest, and then one
  `IN_ATTRIB` when the Mac's report of the write comes back: one extra event,
  never a loop.
- Files the user cannot `chmod` on the Mac (owned by someone else) raise it
  on their folder.
- What makes no event is still up to a second old: a program that polls, or a
  file that nobody watches. A bind mount is not: the kernel asks for its
  source anew (`0003-a-bind-mounts-source-is-asked-for-anew.patch`), since
  `rm -rf dist; mkdir dist; docker run -v ...` mounted the removed folder in
  five tries of eight.
- **A single mounted file that is replaced on the Mac**, not written in place,
  is followed: see point 5. Until the event arrives the container has the new
  content with the old size.
- Each changed file costs about 1 ms: 5000 files changed at once all
  arrived, the last one 3.5 s after the last write.
