# 0029. Linux packages carry one folder, and the AppImage puts it in the user's

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

hideCore for Linux ([ADR 0028](0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md))
is three programs, a base system, `pasta` and Docker's command line. Three
things on the computer name it by its path: the user's systemd service, the
AppArmor profile that Ubuntu asks for, and the links that Docker follows to
Compose and buildx. It also keeps running when its window is closed.

A `.deb` and an `.rpm` have a fixed place. An AppImage is one file that the user
puts anywhere and moves. The usual ones begin with a small program that mounts
the rest through FUSE for as long as the window is open, at another path each
time. None of the three things above survives that.

## Decision

1. **One folder, the same in every package:** `bin/` with our programs, `guest/`
   with the base system, its agent and `pasta`, `docker/` with Docker's command
   line, Compose and buildx, and `licenses.json`. A `.deb` or an `.rpm` puts it
   in `/usr/lib/hidecore`, with `/usr/bin/hidecore`, the service, the app's entry
   and its icons around it.
2. **The AppImage begins with a program of ours** (`crates/hidecore-appimage`). It
   copies the folder to `~/.hidecore/app`, and starts it there. The next starts
   see that the copy is of the same file and go straight on; another version
   takes its place whole. Paths stay, FUSE is not needed, and nothing of others'
   is in front that needs its sources to go along. It is still an AppImage to
   other programs: the mark in its header, a squashfs after it,
   `--appimage-offset` and `--appimage-extract`.
3. **The `.deb` brings the AppArmor profile,** which allows our one program to make
   user namespaces and confines nothing. It is no configuration file to `dpkg`:
   it goes with the package. Where AppArmor is too old to read it there is
   nothing to allow, and it is taken away again. For an AppImage, or a folder
   somebody unpacked, `hidecore start` first tries whether it may have a box. If
   AppArmor is what keeps it from one, it asks for the profile through polkit,
   once for that path.
4. **Removing a package leaves the data and nothing else.** Before the programs
   go, everyone who is logged in has `hidecore leave` run as themselves: hideCore
   stops, takes back its Docker context, its links and its service, and deletes
   its logs and the system it unpacked. Of an AppImage the user runs that
   command, which also deletes the copy.
5. **An update does not stop containers.** The daemon goes on as it is, and the
   next `hidecore start`, or opening the app, puts the new one in its place.
6. **They are built in a container of Debian 12,** and ask for no newer C library
   than 2.35. The build reads that from the programs and writes it into the
   `.deb`. GPUI uses the
   system's Vulkan, fonts and keyboard libraries, so those are dependencies and
   not in the package.
7. **A tag builds them, for both processors, and publishes the release.** The Mac
   has put its app in a draft before it pushes the tag; the Release workflow adds
   the packages, their sources and `SHA256SUMS`, and then publishes. If one
   package fails there is no release, only the draft. The guest in them is the
   one that the Guest workflow built and booted.

*Considered:*

- *The usual AppImage runtime.* FUSE, or unpacking everything at each start, and a
  path that changes. The profile and the service would name a place that is gone.
- *A repository for `apt` and `dnf`.* Updates come by themselves then. It is a
  service to run and a key to keep; a file in the release is enough to begin with.
- *Flatpak and Snap.* Their sandbox keeps a program from making the namespaces
  that hideCore is made of.
- *The profile for `/usr/lib/hidecore` in every package.* Fedora has no AppArmor,
  and openSUSE does not keep namespaces from users.

## Consequences

- An AppImage updates itself, and a `.deb` or an `.rpm` only tells of a new
  version ([ADR 0022](0022-the-app-replaces-itself-whole.md)).
- Someone who is not logged in while a package is removed keeps the unpacked
  system, a Docker context and a link among their services that lead nowhere. `docker context rm hidecore`
  takes the first away.
- An AppImage needs twice its size, once for the file and once for the copy.
- A profile that polkit put in place stays when an AppImage goes: only root may
  take it away. It names a path that the user can write to, so any program of
  the user's can make namespaces through it, as on a system without this limit.
  The `.deb`'s names one that only root can write to.
