# M9 spike: copying a volume without an image

What [ADR 0044](../adr/0044-a-volume-is-copied-by-the-guest-s-own-tar.md) gains, and what it was tried
with.

- **Date:** 2026-12-24
- **Machine:** a cloud VM with 4 processors and 16 GB, x86_64, Linux 6.18.44, no KVM. Its disk is
  ext4 on a virtual drive. **None of this is a Mac's time**, and the daemon's and the VM's part of
  the way are not in it: what counts is the one way against the other.
- **How:** Docker 29 on the machine itself, with the app's own code of before and after,
  and the agent's code behind a stand-in for the daemon. The agent used the `tar` of the guest's
  base system. Three rounds in turns, with `sync` between, on random bytes.

## Times

The lowest and the highest of three. The image for the containers was there already.

| | Duplicate, before | after | Export, before | after | Import, before | after |
|---|---|---|---|---|---|---|
| 38 bytes | 0.54–0.58 s | 0.22–0.25 s | 0.40–0.44 s | 0.21–0.26 s | 0.19–0.22 s | 0.01–0.02 s |
| 1 GB, one file | 2.8–3.2 s | 1.8–2.0 s | 2.0–2.1 s | 1.5–1.7 s | 1.9–2.2 s | 2.4–2.7 s |
| 100,000 files, 210 MB | 2.9–9.5 s | 2.7–2.8 s | 1.5 s | 1.5–1.6 s | 2.3 s | 2.4–2.5 s |

- **The download comes on top of every "before"**: the first copy of 38 bytes, with it, took 4.2 s
  here, on a fast connection. After, nothing is downloaded.
- About 0.2 s of every duplicate and export is Docker counting how large the volume is, for the
  progress bar.
- **An import is slower by a quarter for one large file.** The new way waits until all of it is on
  the disk before the volume appears; the old one left that to the kernel. A duplicate waits as well,
  and is faster all the same, since no byte goes through Docker or the app.
- The 9.5 s are the first round, with nothing cached. The new way came after it in each round, so its
  first round was not cold: the "before" of that row is 2.9 s in the other two.

## In the box on Linux

Debian 13 in a VM, hideCore as a user without root, its own daemon and agent, and the base system with
`tar` in it:

- A volume with 30 MB of random bytes, a sparse file of 1 GB, a link, and a folder with another owner
  and the setgid bit went into a duplicate, into a file, and from a compressed file into a new volume.
  All were the same to `ls -lna`, and the sparse file still took nothing.
- Docker had no Debian image before or after, and no container was made.
- Stopped after 0.4 s, no volume was there.
- The daemon and the agent killed with SIGKILL in the middle: the app said "hideCore stopped before the
  end of it", no `tar` went on, and after the next start neither the volume nor its files were there.
- A folder with whole files and their mark, and an empty volume made after it, as a crash between the
  last two steps leaves them: after the next start the volume had the files.

## In the VM on a Mac

An Intel Mac with macOS 15.8, a hideCore of its own beside the installed one, on 2026-12-24. Other
builds had the Mac very busy, so no times are given:

- A volume with a file of 600 MB, a sparse one of 2 GB, several owners, the setgid and sticky bits,
  ACLs, `user` and `trusted` attributes, a file capability, hard and symbolic links, a fifo, a device
  file, names with spaces and accents, and 3,000 small files. The duplicate, and new volumes from its
  `.tar` and its `.tar.gz`, had the same contents, owners, modes and attributes. The holes stayed holes.
- No image was downloaded, and no container was left.
- Stopped halfway, no volume and no file was there. A name that is taken and a tar that is cut short
  each gave an error that says so.
- The VM's process killed with SIGKILL during a copy: the app said "hideCore stopped before the end of
  it", the next `docker` command started the VM, the source was whole, and nothing was left.

## In WSL

Windows 11 on the owner's computer, with the guest that GitHub built, on 2026-12-24:

- A volume with owners, links, a `user` attribute, a file capability, setuid, setgid and sticky bits, a
  pipe, a sparse file of 1 GB, 3,000 files in one folder, names with accents, and times to the nanosecond. The
  duplicate, and new volumes from its `.tar` and its `.tar.gz`, were the same.
- Stopped at 40% of 3.6 GB: no volume, no file, and the disk's space as before.
- The engine ended during a copy in four ways (its `wsl.exe`, `hidecored`, `wsl --terminate hidecore`,
  `hidecore stop`): the copy ended within 30 ms, and after the next start nothing was left.

## Not tried

- Apple silicon.
- `trusted.*` attributes in the box, where nobody is root of the machine itself.
