# M10 spike: hideOS Minimal as a light machine

Trials 1 to 3 of [ADR 0042](../adr/0042-hideos-is-a-machine-light-or-whole.md), on Linux.

- **Date:** 2026-12-24
- **Machine:** a VM with 2 processors and 3 GB, x86_64, Ubuntu 26.04, Linux 7.0.0, in QEMU
  without KVM. **Its times are slow ones:** what counts is the order between the systems.
- **Image:** `ghcr.io/youhide/hideos:minimal-edge`, `sha256:c70ab2d3b491…`, version 62, with
  oxinit 0.2.0. `minimal-beta` and `minimal-stable` were the same digest.
- **Files:** its root layer, checked against its digest, without `/usr/lib/firmware` and
  `/usr/lib/modules`: 7,510 of 22,731 entries, 329 MB on the disk.

## How it was run

By hideCore: its daemon, its box, and a copy of its agent with these changes, which are not in
hideCore:

- a third kind of init: `/usr/bin/oxinit` in the place of `/sbin/init`, stopped with SIGTERM,
  and exit code 133 means "start again";
- a session that becomes the user by itself (groups, IDs, `HOME`, `SHELL`, `USER`) and then runs
  what `su` would have run;
- the system and the machine's own folders mounted apart, as below;
- the owner of the user's files changed only in the machine's own folders.

All else was as it is: namespaces, IDs, cgroup, console, network, `container=hidecore`, and the
wait for the file that says that it is up. A script made the machine's folder, not the app, and
wrote the names, the machine ID and the user into `/etc`.

## Trial 1: oxinit as a machine's PID 1

**It works.** With the image's own `default` target and one unit of ours that writes to the file:

| | |
|---|---|
| Up | yes. oxinit knows that it is in a container, mounts nothing and leaves the watchdog alone |
| Active | dbus, udevd, hideupd, NetworkManager, ntpd-rs, oxlogd |
| Not right | `console` has no terminal, ends at once, and is started again and again, with a longer wait each time, at least ten times. iwd ends: no `rfkill` |
| Does nothing here | `swap`, `tpm-enroll`, `boot-ok`: they end well, and say why in the console |
| Network | the address and the names that hideCore gives work. NetworkManager takes the interface as somebody else's |
| Time | ntpd-rs has no source and changes nothing |
| `hidecore machine stop` | 0.9 s, exit code 0 |
| `reboot` inside | exit code 133. With that taken for "start again", the machine is back by itself |
| `poweroff` inside | exit code 0, and the machine is off |
| Sleep | after 5 minutes without use, as the others: it is a shutdown. `hidecore shell` has it back in 2 s |

Without the change for 133, the agent would take a restart for a machine that was turned off.

**Targets.** Two rounds in turns, each start timed by `hidecore machine start`, memory and
processes of the whole machine 20 s later:

| | Start | Memory | Processes and threads |
|---|---|---|---|
| The image's own | 1.9–2.0 s | 7 MB | 12 |
| `setup`, `networkmanager`, `ntpd-rs` | 1.1 s | 5–6 MB | 11 |
| `setup`, `dbus` | 1.3–1.4 s | 1 MB | 4 |
| Ubuntu 26.04, for comparison | 6.9–8.9 s | 7 MB | 5 |

- The memory is what the cgroup was charged. Files that were in the cache before are not in it.
- The very first start of the image took 10 s, with nothing cached.

## Trial 2: the system apart from what is the machine's own

`etc`, `var` and `home` were copied from the image into the machine's own folder, with owners and
modes. Then the user was written, and nothing else.

**It starts, and `hide setup` does the rest**: groups, the bus's user, `/etc/shadow`,
`/etc/subuid`, and what belongs in `/var`. Root's home is `/var/root`, so it is the machine's own.
The machine's root cannot make the system writable again: `mount -o remount,rw` is refused.

**The whole image read-only as `/`** has one fault: what is not there cannot be made. A shared
folder at `/media`, which the image does not have, kept the machine from starting ("Read-only file
system"). On a Mac, `/Users` and `/Volumes` would be such folders.

**A root in memory with only `/usr` from the image, read-only,** has not: `etc`, `var` and `home`
mounted from the machine's own, `bin`, `sbin`, `lib` and `lib64` as links, and the rest made
empty. The same shared folder worked, and so did everything in trial 3.

**An update.** No second version is published, so the next system was a changed copy of the first:
another version number, a program more, one less, two of `/etc`'s files changed and one more.
hideOS's rule for `/etc` was a script of ours after `merge_etc`.

| File in `/etc` | After the update | After going back |
|---|---|---|
| changed by the user and by the image | the user's | the user's |
| changed by the image only | the old one | the old one |
| deleted by the user | there again | there |
| new in the image | there | there |
| made by the user | there | there |
| `os-release` | version 63 | version 62: it is a link into `/usr` |

The user's data in `/home` and `/var` stayed, programs of `/usr` came and went, and the machine
was up each time with the same units.

**Two machines on one system do not work well on Linux.** There, each machine's files belong on the
disk to its own range of IDs ([ADR 0031](../adr/0031-on-linux-a-machine-has-ids-of-its-own.md)). The
second machine started and gave a shell, but all of the system was `nobody`'s, and `mount`'s
setuid bit was worth nothing. In hideCore's VM the mount translates the owners, so it should work
there. That was not tried.

## Trial 3: a session without `su`

- **`hidecore shell` gives zsh** as the user, with a terminal of the right kind and size and the
  folder it was called from, where that is shared. The user can write there.
- **The history** is in `~/.zsh_history`, and is there in the next session.
- **When the window closes**, what ran in the background is ended. What was started with `nohup` or
  `setsid` stays, and `hidecore machine list` names it as what uses the machine.
- **`oxctl` as the user** is refused by the system's oxinit, as it should be. There is no `sudo`, so
  nobody but root from outside can ask it anything.
- **`oxinit --user`** works, with `/run/user/ID` and a cgroup that belong to the user: a service with
  a memory limit had that limit, came back after it was killed, and all of it ended within 0.1 s of a
  SIGTERM. The machine's own stop took no longer with it running.
- **Its cgroup has to be empty at its start.** With one more process in it, even the one that waits
  for it, or when an earlier `oxinit --user` left it divided, it runs without cgroups, and refuses
  services that have limits. hideCore's way into a machine has such a waiting process.

## Also seen

- `hide setup` gives the user the IDs from 100000 on for containers. On Linux a machine has 65,536 in
  all, so those are not there. In the VM it has a million.
- The image has no `/usr/local`, so hideCore's commands (`xdg-open` and the like) have no place in the
  `PATH`. They are in the machine, at `/run/hidecore/bin/hidecore`.
- The image has none of `ps`, `setpriv`, `su`, `sudo`, `curl` and an SSH server.

## Not tried

- hideCore's VM and its kernel, a Mac, and Apple silicon.
- hideCore on Windows.
- An update between two versions that were published.
- `hidecore ssh`, the names of a machine, and its ports.
- Containers inside such a machine.

# Whole: hideOS in a window on a Mac

Trials 4 and 5 of [ADR 0042](../adr/0042-hideos-is-a-machine-light-or-whole.md), run on 2026-12-24 on the Intel
MacBook Pro of 2018 (i7-8750H, macOS 15) while other builds ran on it, so the times are rough. The disk was hideOS's
Workstation (image version 120), installed into a raw file by hideOS's own recipe. The virtual machine had 4
processors, 4 GB, UEFI, Virtio's disk, network, graphics and sound, and USB's keyboard and pointer
([whole.swift](m10-hideos/whole.swift)).

## It starts

| After the start | |
|---|---|
| oxinit runs | 2.8 s |
| the login's service is started, and hideOS calls the start good | 3.4 s |

The firmware found the boot loader by itself. Network and names worked. The desktop came whole at the first login, with
panel and dock, and its terminal (hideTerm) opened.

## It is drawn by the processor, and can be used

Virtio's graphics offer no 3D (`-virgl`), so Mesa's llvmpipe draws. The keys and the pointer came through the window's
own view, and a program inside timed the frames ([feel.c](m10-hideos/feel.c)).

| | 1440×900 | 2880×1800, scale 2 |
|---|---|---|
| A key to the next frame, median and 90% of 40 | 14 and 16 ms | 44 and 47 ms |
| Moving the pointer | 53 frames/s | 51 frames/s |
| Dragging a terminal's window | 29 frames/s | 18 frames/s |
| Processors used with the terminal open and nothing done | 0.15 | 0.26 |
| Processors used by an idle desktop | 0.02 | not measured |

"The next frame" is the first one after the key. That it has the letter was not checked. It does not count the time
that macOS takes to show it.

**The login screen is dear**: with nobody at it, it used between 0.7 and 1.7 processors at 1440×900 and all four at
2880×1800. That is hideOS's to look at.

The VM's process had 1.6 GB at the login and 3.7 GB after some use. It does not get smaller again on this Mac.

## The firmware proves nothing

- "Secure boot disabled", and there is no `SecureBoot` variable at all. A changed kernel image was not tried: nothing is
  there that could refuse it.
- No TPM: a disk that is encrypted opens with a passphrase.

## Ending it

- The power button (`requestStop`) in a session: hideOS asks "Shut down now?", and does it by itself after a minute.
- The same at the login screen: nothing happened, not even in a minute and a half. What asks the user is a part of the session.
- `poweroff` inside: the VM ended in a few seconds each time.

## In hideCore's own code

`hidecore-platform` has this kind of machine now (`macos/computer.rs`), and `examples/computer.rs` runs it. On the same
Mac, with the same disk:

- The window was there after 0.3 s and the machine had started after 0.9 s.
- Its window closed, the machine went on, and the window opened again on it.
- A closed window saves nothing at the login screen: hideOS used 1.3 processors with it and without it.
- The power button at the login: after a minute and a half the program said that the machine stays on, and left it on.

With the daemon, the app and the command line, on the same Mac and with a copy of that disk:

- `hidecore machine start` came back with the window open, and the list had it as running two seconds later.
- The daemon ended and began anew: the machine went on, was found as it was, and its window was opened again.
- Told to turn off at its login screen, it was "turning off" for a minute and a half, and then "still on". Told again,
  "turning off" again. `--cut` ended it at once. hideOS has since made its power button work there; that image was not
  tried.
- It cannot be deleted while it is on.

- The daemon ended and the whole app was put in the place of another, as an update does: the machine went on in the same
  program, and the new daemon found it.
- `hidecore leave` asked it to turn off, waited a minute and a half and said that it is still on, which is right for that
  image. `hidecore delete` ended it, and nothing of it was left.

Not tried with it: turning off from a session.

With the installer that hideOS publishes, version 132, on 2026-12-29, while other builds ran on the Mac:

- `hidecore machine create hideos` fetched 1.9 GB, installed it with nobody answering anything, and had it started after
  4 min 32 s. The installer was gone after that, and the new computer took 3.7 GB of the disk.
- Told to turn off at its login screen three times, it was off each time, after 1.5 s in the one that was timed, and
  stayed off. It started again after each.

Not tried with it: a session, and an update inside it, because there is no older installer to begin from.

## What it changes

- The size of the screen has to be ours to choose. The view's own way (`automaticallyReconfiguresDisplay`) gives every
  pixel of a Retina screen, which is three times slower for a key. COSMIC also keeps the size that it had last for a
  screen, so a new size is not taken by itself.

Not tried: Apple silicon, for which there is no hideOS yet; sound; the clipboard, for which hideOS has no agent; the
Mac's folders; changing the window's size; video; a Mac that sleeps; how it feels to a person's hand.
