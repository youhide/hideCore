# 0047. Folders on a Windows drive keep no Linux owners, and a database goes into a volume

- **Status:** Proposed
- **Date:** 2026-12-25

## Context

A project's Compose file often has `./data:/var/lib/postgresql`. In a folder on a Windows drive PostgreSQL does not start:

```text
initdb: error: could not change permissions of directory "/var/lib/postgresql/18/docker": Operation not permitted
```

Every file there is root's and has the mode 0777, whatever `chmod` and `chown` say, and PostgreSQL insists on a folder
of its own. On the Mac a patch to our kernel solves it ([ADR 0024](0024-on-a-share-the-owner-is-whoever-asks.md)). On
Windows the kernel and the server of the files are WSL's ([ADR 0033](0033-on-windows-the-box-runs-in-a-wsl-distribution.md)).
MariaDB 12 and Redis 8 start in such a folder and keep their data.

WSL can keep owners and modes: its mount option `metadata`
[writes them into the file](https://learn.microsoft.com/en-us/windows/wsl/file-permissions), as attributes of NTFS that
are called `$LXUID`, `$LXGID` and `$LXMOD`. The launcher mounts the drives itself, so the option is one word there. No
`.wslconfig` and no `wsl.conf` of anybody's is needed.

All that follows was tried on 2026-12-25, on Windows 11 (26300) with WSL 3.0.5, in folders made for it. The guest was the
one of 0.8.0, with that word added to the launcher.

### PostgreSQL works with it

`postgres:18` and `postgres:18-alpine` start on `./data`, and had all their rows after a restart of the container, after
`kill` right behind a benchmark, after `down` and a second `up`, and after a restart of hideCore. `pgbench` with four
clients: 1,150 transactions a second. In a volume it had been 1,570, in another run. Making and listing 1,500 files took
as long with the option as without.

### What it does to everybody else

The option has to do with writing. **What is written counts for every distribution, also for one that has the option
off,** as it is by default. There are no private notes for hideCore in these files.

| With the option on all shared folders | What happens |
|---|---|
| Files that are there | Stay as they are: no attributes, 0777, and `git status` in a container is clean |
| A file that a container makes | Gets attributes: owner 2000000000, mode 0644 |
| The user's Ubuntu, with WSL's defaults | **May not write to such a file, nor add one to such a folder.** Git there stops with "dubious ownership" |
| A file that Windows changes while a container watches | Gets `$LXMOD`, since we raise the event by setting the mode it has ([ADR 0015](0015-file-events-reach-containers.md)). So we would write into files that no container touched |
| A repository cloned in a container | Has `core.filemode` true, where it is false today. Git for Windows then reports each executable script as changed |
| Another user in a container, in a folder that root made there | "Permission denied", as on Linux. Today it works |
| Copying with Explorer's calls, `copy` or `robocopy` | Takes the attributes along, to another drive too |
| ZIP, and Windows' own `tar` | Leave them behind |
| Windows' own rights (`icacls`) | Are the same before and after |

A Windows program that replaces a file, instead of writing into it, takes the attributes away. Then the file is 0777 again.

**The IDs cannot be the container's own.** Root in the box is user 2000000000 outside of it, so that is what lands in the file:
999 in a container is written as 2000000999. Linux could translate it with an ID-mapped mount, but its 9p file system,
which WSL uses here, does not allow one (`fs/9p/vfs_super.c` of WSL's 6.18 lacks `FS_ALLOW_IDMAP`). Small numbers would be
worse in any case: 999 is somebody in the user's Ubuntu.

**Taking them off again:** Windows has no command for it. Without the option `chown` and `chmod` report success and change
nothing. What works is `chmod` and `chown` in a distribution that has the option on, or a copy through a ZIP.

### The option on one folder

The launcher can mount one folder more, with the option, over its place in the share. Tried: a project shared as ever, with
`metadata` on its `data` only. PostgreSQL works, the attributes are in `data` alone, and the project's other files are
as before. The user's Ubuntu may not read `data`, which is right for a database, and is so on any Linux.

### What there is already

- **A volume.** One line in the Compose file, faster, and the data can be copied out ([ADR 0044](0044-a-volume-is-copied-by-the-guest-s-own-tar.md)).
- **A fast folder** ([ADR 0017](0017-hybrid-folders-through-an-oci-runtime.md)): `"~/Git/shop" = ["data"]` in
  `config.toml`, and the Compose file stays as it is. Tried with PostgreSQL 18: it starts, and has its rows after a restart
  of hideCore. The folder is empty on Windows. **But taking the project out of the list deletes the data,** which is right
  for `node_modules` and wrong for a database.

### Found beside it: files that have owners already

This is so today, and with no change of ours. A user whose own distribution has `metadata` on, which many guides advise, has
projects whose files say 1000 and 0644. The box has no user 1000 of the outside. So a container reads them, and may not
write, not even as root: `Permission denied`. `chmod -R a+rwX` in that distribution puts it right (tried). The owner then
shows as `nobody`.

## Decision

1. **The shared folders stay without `metadata`.** One container that writes would shut the user's own Ubuntu out of
   their project, and we would write into files that nobody asked us to touch.
2. **A database's files go into a volume,** and the guide says so, with PostgreSQL's own message to be found by. It does
   not advise a fast folder for data.
3. **hideCore says it where it happens.** The daemon reads the requests that create containers anyway, to translate their
   paths. If one mounts a folder of a Windows drive at a place that PostgreSQL's images keep their data in, the
   answer gets a line in its `Warnings`: the folder keeps no owners, use a volume. `docker run` and `docker compose up`
   print such lines (tried).
4. **The guide tells of files that have owners already,** with the command that puts it right.
5. **The option on one named folder** is not built now. It works, and would be the way if people need a database's files
   on the Windows drive: `owners = ['~\Git\shop\data']` under `[shares]`. It has to be asked for by name, folder by folder.

## Alternatives considered

- **`metadata` on every share:** PostgreSQL just works, and the table above is the price.
- **`metadata` on a folder by itself, when a container's `chown` fails there:** the mount would have to change under a
  running container, and a user would find out by their Ubuntu that we had written owners.
- **Telling programs that `chown` worked:** WSL's server already does that for root. PostgreSQL runs as a user of its own,
  and looks at the owner afterwards.
- **Another server for the files,** ours or virtio-fs with our kernel's patch: the kernel is WSL's.
- **More IDs in the box,** so that it has a user 1000 of the outside: it would make root in the box root over whatever in the
  distribution has these IDs. That it has none but the user's is a thing to keep.

## Consequences

- A Compose file with a database in `./data` needs a change on Windows, and the user is told which.
- Nothing of ours is ever left in the user's files.
- Two things on Windows stay different from Linux and from the Mac: modes that do not hold, and owners.

## Open

- Other images that insist on an owner. MySQL, MongoDB and Elasticsearch were not tried.
- WSL's virtio-fs, experimental and off by default: whether its owners are the same.
