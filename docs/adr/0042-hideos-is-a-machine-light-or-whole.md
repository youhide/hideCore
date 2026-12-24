# 0042. hideOS is one more system for a machine, light or whole

- **Status:** Proposed
- **Date:** 2026-12-24

## Context

[hideOS](https://youhide.github.io/hideOS/) is this project's sibling: a sealed Linux system with
[oxinit](https://github.com/youhide/oxinit) as its PID 1. It is to be in *New Machine* like Ubuntu or
Fedora (M10 in the [roadmap](../ROADMAP.md)). This says what hideCore does for it, what hideOS and oxinit
have to have first, and what has to be tried before any of it is written.

It differs from the other systems in what a machine ([ADR 0023](0023-linux-machines.md)) takes for
granted. They are folders that a package manager changes. hideOS is an image that is replaced whole, and
only `/etc`, `/var` and `/home` are the computer's own. It has no package manager.

### What was read and measured

The published image `ghcr.io/youhide/hideos:minimal-edge` on 2026-12-24
(`sha256:c70ab2d3b491…`, image version 62), listed without running it, and the documents of hideOS
(20c1417) and oxinit (v0.2.2):

| | |
|---|---|
| Download | 1,253 MB for the root, 35 MB for the kernel (UKI). Workstation: 1,840 MB |
| Unpacked | 1,459 MB: firmware 985 MB, modules 146 MB, **all the rest 328 MB** in 7,375 entries |
| Processors | x86_64 only |
| PID 1 | `/usr/bin/oxinit`. There is no `/sbin/init` |
| Not in Minimal | `su`, `sudo`, `login`, any SSH server, `ip`, `/etc/shadow` |
| `default` target | asks for a shell on the console, `hideupd`, NetworkManager, iwd, udev, NTP, swap, TPM and `boot-ok` |
| oxinit in a container | with `$container` set, SIGTERM is an ordered power-off that ends with exit code 0, SIGINT a restart that ends with 133. It mounts only what is not mounted |
| oxinit's own "ready" | not found: it takes `sd_notify` from its services, and says none itself |
| Units | one in `/etc/oxinit/units` takes the place of the packaged one, whole. There is no masking: what a target asks for is changed in the target |

### Not known

These are questions to hideOS, and nothing here rests on a guess about them:

1. How the trial of a light machine there was started, and what it had at `/etc`, `/var`, `/home`,
   `/run` and `/tmp`.
2. What worked in it, what failed, and what was changed for it.
3. Whether oxinit was seen to end as PID 1 of a PID namespace of ours, and by what one knows that it is up.
4. Whether an image without kernel, firmware and modules is planned, and under which tag.
5. What hidelogin and `oxinit --user` need for a session that opens without a login on a terminal.

## Decision

### 1. Two kinds, and the edition decides which

| | **Light** | **Whole** |
|---|---|---|
| Edition | Minimal | Workstation |
| Where | macOS, Linux, Windows | a Mac |
| Runs on | hideCore's kernel, beside the other machines | a virtual machine of its own |
| Memory | shared, taken as needed | a fixed part of the Mac's |
| Seal, automatic way back, updates | no: hideCore brings a new image | yes, but see 5 |
| Folders, ports, names, *Files* | as in every machine | folders, and the rest later |

- *New Machine* has hideOS among the systems, and where the others have releases it has the two
  editions. Nobody is asked for a kind: a sentence below the edition says what it is. For Minimal: "It
  runs on hideCore's Linux and shares its memory. It is not sealed, and hideCore updates it." For
  Workstation: "A computer of its own, with its desktop in a window. It takes 4 GB of this Mac's memory
  while it runs."
- Workstation is not offered on Linux and Windows, where hideCore has no virtual machine of its own.
- What cannot be had on this computer is not in the list: no hideOS on a Mac with Apple silicon until it
  is published for that processor.
- The channel is `stable` once there is one, and `edge` in *More*, with the word for what it is.

### 2. Light: the system is one folder, and what is the user's another

A machine's folder gets two parts: `system/`, the image's files, one folder for each digest, and `own/`
with `etc`, `var` and `home`. The launcher mounts the system read-only as the root and the three over it,
with `/tmp` and `/run` in memory as in every machine. So nobody writes to `/usr` by accident, an update is
another `system/`, and what the user has is never touched by one.

It is not a seal. The files are checked against the image's digest when they come, and not each time they
are read, and the machine's root is kept out by a mount and not by a signature. The app does not say
"sealed" of it.

*Considered:* the image copied into one folder, as for the others. An update would then have to know which
files are the user's, which is what hideOS was made to avoid. *Its own composefs image* in the machine:
that needs fs-verity on the disk below, which is ext4 on a Mac and anything on Linux, for a seal that the
kernel's owner, hideCore, could lift anyway.

### 3. Light: a third init

`Init` has `Systemd` and `OpenRc`, and gets `Oxinit`:

| | What hideCore does |
|---|---|
| Start | runs `/usr/bin/oxinit` in the place of `/sbin/init`, with `container=hidecore`, as now |
| Ready | waits for `READY=1` on the socket that every machine has in `NOTIFY_SOCKET`. oxinit would have to say it once its `default` target is reached, as systemd does. Until it does: a unit of ours that writes to the file that Alpine writes to |
| Stop | SIGTERM, then waits until PID 1 has ended |
| `reboot` inside | exit code 133 starts the machine again, as the kernel's word does now for the others |
| Sleep | unchanged: the machine's cgroup |
| A session | hideCore enters the machine as now, and becomes the user by itself: groups, home, shell and `PATH` from the machine's own files, in a cgroup of ours. Minimal has nothing that could do it (`su`, `sudo`) |
| The user | written to `/etc/passwd` and `/etc/group` as in the others, with zsh as the shell and no failure where `/etc/shadow` is missing |
| Root | as long as there is no `sudo`: `hidecore shell` gets a way to be root in a machine, which every system can use |
| `hidecore ssh` | not offered until hideOS has a server. It needs one that takes a connection as its input and output, and no port |

A session of ours is not one of hidelogin's, so what `oxinit --user` starts is not there. Whether it should
be is question 5.

### 4. Light: where the image comes from, and updates

- **A light image is hideOS's to publish**, without kernel, firmware, modules, and with a `default` target
  that asks for nothing that only a computer has. Taking the full one and leaving 1,131 MB of it out
  would work, at 1,253 MB of download for 328 MB. So light machines wait for that image.
- **It is had like the others'**: the tag is resolved over TLS to a digest, every byte is checked against
  it, and the digest is kept with the machine. When hideOS signs its images, the signature is checked with
  a key that hideCore carries, and an image without one is refused from then on.
- **An update** is another digest behind the machine's channel. hideCore looks for one when the page is
  opened, at most once a day, and says so on the machine's line. It is loaded beside the one that runs and
  is there at the machine's next start. The one before stays until the next update, and *Go Back* starts
  it again. `/etc`, `/var` and `/home` stay as they are in both directions, as on a hideOS computer.
- `hideupd` does not run in a light machine: it would update a disk that is not there.

### 5. Whole: a virtual machine beside the engine's

What `hidecore-platform` has to learn, which has one kind of VM today, with a Linux kernel and no screen.
This is by Apple's documentation as we know it, and not tried:

| | With Virtualization.framework |
|---|---|
| Boot | `VZEFIBootLoader`, with a file of its own for the firmware's variables (macOS 13) |
| Disk | a sparse file of 64 GB unless chosen otherwise, which takes only what is in it |
| Screen | `VZVirtioGraphicsDevice`, shown by `VZVirtualMachineView`, which follows the window's size |
| Keyboard, pointer, sound | the framework's USB keyboard and pointer, and Virtio sound |
| Clipboard | `VZSpiceAgentPortAttachment`, which needs an agent in hideOS |
| Folders | virtio-fs, mounted by hideOS. The caller's rights of [ADR 0024](0024-on-a-share-the-owner-is-whoever-asks.md) are a patch in our kernel and not in hideOS's |
| Snapshot | a clone of the disk's file on APFS, with the machine off |

- **A process of its own for each**, which has the VM and its window together, since the view needs the VM
  in its own process. The daemon starts it and knows whether it runs. A crash there takes one machine and
  not Docker. Closing the window leaves the
  machine on, and its line in the app opens it again.
- **Memory** does not come back on its own ([ADR 0010](0010-memory-comes-back-by-stopping.md)), so the form
  says the amount before the machine is made, and the machine is off when it is off.
- **Installed without questions**: hideOS gives a disk that is ready to start, or its installer takes its
  answers from hideCore. The first start asks what a new computer asks (`hidesetup`).
- **What it proves is less than on a computer.** As far as we know the framework's firmware checks no
  signature and has no TPM for a Linux guest. Then the kernel image is not refused when it was changed
  from outside, and the disk opens with a passphrase and not by itself. Inside, everything from the
  kernel on is as on a computer: the read-only system, the updates and the three tries. The app says that
  the Mac's owner can change it.
- **The desktop is drawn by the processor**, as far as we know: the framework's graphics have no 3D for
  Linux. Whether COSMIC is pleasant so on the Macs we have decides whether this is offered at all.

*Considered:* QEMU, which has Secure Boot, a TPM and 3D. It is GPL, large, and slower to maintain, for a
second virtual machine next to the one we have. *The desktop of a light machine in a window*, by the way
that single programs are to be shown: worth a look after those exist, and it is not hideOS as a computer.

### 6. What hideOS and oxinit have to have

| | For | Whose |
|---|---|---|
| An image without kernel, firmware and modules, by channel, with a target for it | Light | hideOS |
| Images for aarch64 | Macs with Apple silicon, both kinds | hideOS |
| `READY=1` to the `NOTIFY_SOCKET` that oxinit itself was started with | Light | oxinit |
| An SSH server, off until asked for, keys only, that can serve one connection from its input | `hidecore ssh`, reaching it from elsewhere | hideOS |
| A signature on the image, and the key | Light | hideOS |
| A ready disk, or an installer that asks nothing | Whole | hideOS |
| An agent for the clipboard and the window's size | Whole | hideOS |

### 7. What is tried first, in this order

Each can end it or change it, and none needs code in the app:

1. **oxinit as a machine's init**: the published Minimal, unpacked without firmware and modules, in a
   machine's namespaces with its own user IDs. Is it up, does it stop within its grace, does `reboot` come
   back? On Linux first, then in the VM.
2. **The two folders**: a start with `/usr` read-only and an empty `etc` and `var`, and a second image
   digest over the same ones.
3. **A session without `su`**: zsh, its history, a program in the background, what is left after it.
4. **EFI boot of hideOS on the Intel Mac**, to a login, with the screen in a window: does it start, how fast
   is the desktop, what does an idle one cost? The answer decides on Whole.
5. **The firmware's limits**: is a changed kernel image refused, is there a TPM?
6. **The same on Apple silicon**, once there are images for it.

1 to 3 lead to light machines, and 4 and 5 to whole ones. They do not wait for each other.

## Alternatives considered

- **hideOS only as a container image** (`docker run`), which works with what is there today. No services, no
  user and no place in *Machines*: it would not show what hideOS is.
- **Only Whole.** It is the real one, and only for Macs, with a fixed amount of memory. Minimal is wanted
  where the other machines are.
- **Only Light, with a desktop in it.** That needs the windows of Linux programs first, and never shows the
  seal, the updates or the boot.

## Consequences

- hideCore gets a kind of machine whose system it replaces as a whole. That is new for it, and could serve
  other systems made so.
- Entering a machine without its `su` is one way for all of them later, and one thing less that a
  machine's image has to bring.
- A second kind of VM on the Mac means a second one to keep fast, to stop at logout and to show in
  *Activity*, with memory that is not the engine's.
- hideOS's releases become something that hideCore depends on: a light image that does not start has to be
  found before its channel moves. The trial of step 1 can run for each image, on Linux, without a Mac.
