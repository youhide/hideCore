# 0042. hideOS is one more system for a machine, light or whole

- **Status:** Withdrawn on 2026-12-30
- **Date:** 2026-12-24

**Withdrawn, and why.** All of this was built or tried, and then taken out before any release. It needed a second kind of
virtual machine, with a window of its own, and another one on each system. That made hideCore larger and slower to
finish, for something that containers and Linux machines do not need. The code, its trials and the spikes named below are in
the branch [`archive/whole-computers`](https://github.com/youhide/hideCore/tree/archive/whole-computers). What follows is the decision as it stood.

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
| oxinit in a container | with `$container` set to anything, SIGTERM and SIGPWR are an ordered power-off, SIGUSR1 a halt and SIGINT a restart. It ends with exit code 0 for the first three and 133 for the restart. It mounts only what is not mounted |
| oxinit's own "ready" | none: it takes `sd_notify` from its services, and does not use the `NOTIFY_SOCKET` that it was started with. From inside, `oxctl status default` tells |
| Units | one in `/etc/oxinit/units` takes the place of the packaged one, whole. There is no masking: what a target asks for is changed in the target |

### What hideOS answered

hideOS's own side answered questions about this. All of it is from reading its source and oxinit's, but
for what is marked as tested. Since then trials 1 to 3 below were run on Linux, and what they
showed is in the decision and in [the spike](https://github.com/youhide/hideCore/blob/archive/whole-computers/docs/spikes/m10-hideos.md).

- **`/etc` is not empty on a computer.** `hide install` fills it from the image's own `/etc`.
- **`hide setup` is the first unit of every start**: machine ID, system users, what packages need in
  `/etc`, `/var` and `/run`, and `/etc/subuid`. It leaves alone what exists.
- **The `multi-user` target** requires `console`, and wants `setup`, `banner`, `swap`, `tpm-enroll`,
  `hideupd`, `networkmanager` and `ntpd-rs`. The edition's `default` adds `boot-ok`. A light machine
  should do without `console`, `swap`, `tpm-enroll`, `hideupd` and `boot-ok`.
- **oxinit as PID 1 of a PID namespace** is tested there with `docker run`, and `docker stop` ends it with
  exit code 0. Not tested: user IDs that are shifted, our launcher, and a real 133.
- **`oxinit --user`** runs as the user. It needs `HOME`, `XDG_RUNTIME_DIR` with mode 0700,
  `DBUS_SESSION_BUS_ADDRESS` if its services use the bus, and a cgroup that is the user's for units that
  need one. Whoever starts it ends it, with SIGTERM or SIGHUP. A unit of the system with `user = "NAME"`
  can run it without any session, but such a one has no cgroups today.
- **hidelogin, PAM's stacks, `su` and `sudo` are not in Minimal.** Their advice is what is decided below:
  enter without hidelogin, and make the runtime folder and the cgroup.
- **An update's rule for `/etc`** (`merge_etc` in `crates/hide/src/deploy.rs`): the machine's file always
  wins. What is missing is added, also a file that was deleted, and only `/etc/os-release` is replaced.
  Going back does not take away what was added.
- **The image has no signature.** Its digest is in the kernel image (UKI), which a light one has not.
- **`hide install`** takes the image, the disk, the user and the encryption as arguments, and asks
  nothing. What is missing is a way for hideCore to hand them over.
- **No light image is planned.** One from the same recipes is possible, and both making and publishing it
  need the owner's yes.

### Tried since, on Linux

The published Minimal image without firmware and modules, in hideCore's own box, with a changed copy of
its agent ([the spike](https://github.com/youhide/hideCore/blob/archive/whole-computers/docs/spikes/m10-hideos.md)):

- **oxinit works as a machine's PID 1**, with shifted user IDs. SIGTERM ends it in 0.9 s with exit code 0,
  and a `reboot` inside does come out as 133.
- **`console` gets in the way**: it has no terminal, and is started again and again. `swap`, `tpm-enroll`
  and `boot-ok` do nothing and harm nothing. iwd ends for want of `rfkill`.
- **`setup` and `dbus` are enough.** With them alone the machine has 4 processes and threads and is
  charged 1 MB, against 12 and 7 MB with the image's own target.
- **The read-only system works**, and so does the rule for `/etc`, with a script of ours in place of
  `merge_etc` and a changed copy in place of a second version.

### Tried since, on a Mac

Workstation on the Intel Mac, in a virtual machine of its own ([the spike](https://github.com/youhide/hideCore/blob/archive/whole-computers/docs/spikes/m10-hideos.md)):

- **It starts by itself from UEFI**, and is at its login in 3.4 s.
- **It can be used without 3D.** At 1440×900 a key is answered in 14 ms and a window is dragged at 29 frames
  a second. With every pixel of a Retina screen that is 44 ms and 18 frames.
- **An idle desktop costs 2% of a processor**, but its login screen one or more, which hideOS has to look at.
- **The firmware has neither Secure Boot nor a TPM.**
- **The power button works in a session** and does nothing at the login.

With hideOS's own installer, made from its branch and fetched from the same Mac, `hidecore machine create` took
two minutes to the first start, without a question. Then came the language, the keyboard, the time zone and the
account, the login and the desktop. The disk's file had 7.3 GB. The power button turns the desktop off after a
question, and does nothing during that first start: there only cutting the power is left, until hideOS
answers it.

### Not known

- All of this in hideCore's VM, with its kernel, on a Mac and on Windows.
- An update between two versions that hideOS published: there is only one so far.
- Containers inside such a machine, its name and its ports.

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
  while it runs." The amount is the one that is chosen in the form, and changes with it.
- Workstation is not offered on Linux and Windows, where hideCore has no virtual machine of its own.
  [ADR 0050](0050-whole-hideos-on-linux-and-windows-through-kvm.md) proposes one.
- What cannot be had on this computer is not in the list: no hideOS on a processor that it
  is not published for.
- The channel is `stable` once there is one, and `edge` in *More*, with the word for what it is.

### 2. Light: the system is one folder, and what is the user's another

A machine's folder gets two parts: `system/`, the image's files, one folder for each digest, and `own/`
with `etc`, `var` and `home`. The root itself is in memory and empty at each start. The launcher mounts
`system/usr` into it, read-only, and the three of `own/`, and makes the links `bin`, `sbin`, `lib` and
`lib64`, with `/tmp` and `/run` in memory as in every machine. So nobody writes to `/usr` by accident, and
an update is another `system/`. The whole image as a read-only root was tried first: then a shared folder
that the image does not have, such as `/Users` or `/media`, has no place, and the machine does not start.

- **When a machine is made**, `own/etc` is a copy of the image's own `/etc`, with its owners and modes, as
  `hide install` does it. `own/var` and `own/home` begin as the image has them. Then the user is written.
  `hide setup` does the rest at every start.
- **An update goes by hideOS's rule for `/etc`**, so that a machine and a computer do the same. A file
  that is there stays as it is, also where the new image has another one: the user's wins, whether they
  changed it or not. A file that is not there is added, so one that the user deleted comes back. Only
  `/etc/os-release` is replaced. `own/etc` is therefore not quite untouched by an update, and *Go Back*
  leaves there what was added. `own/var` and `own/home` are not touched.
- **At most two `system/` folders for each machine**: the one that runs and the one before. In hideCore's
  VM, machines with the same digest share a folder: the mount says whose the files are. On Linux each
  machine has its own copy, 329 MB, because there a machine's files belong on the disk to its own IDs ([ADR
  0031](0031-on-linux-a-machine-has-ids-of-its-own.md)). Tried with one folder for two, the second machine
  started, but its system was `nobody`'s and no setuid bit counted. One that no machine has any more is what
  *Delete Unused* counts and deletes, and it goes by itself when a third would come.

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
| Ready | a unit of ours, after the `default` target, writes to the file that Alpine writes to. Once oxinit says `READY=1` to the `NOTIFY_SOCKET` that it was started with, as systemd does, that takes its place |
| Units | a `default` target of ours in `own/etc/oxinit/units`, for as long as the image has none for a light machine: only `setup`, `dbus` and the unit that says that the machine is up. NetworkManager, ntpd-rs, udevd and iwd are not missed: hideCore sets up the network, and the clock is the kernel's |
| Stop | SIGTERM, then waits until PID 1 has ended |
| `reboot` inside | exit code 133 starts the machine again, as the kernel's word does now for the others |
| Sleep | unchanged: the machine's cgroup |
| A session | hideCore enters the machine as now, and becomes the user by itself: groups, home, shell and `PATH` from the machine's own files, in a cgroup of ours. Minimal has nothing that could do it (`su`, `sudo`) |
| The user | written to `/etc/passwd` and `/etc/group` as in the others, with zsh as the shell and no failure where `/etc/shadow` is missing |
| Root | as long as there is no `sudo`: `hidecore shell --root NAME`, which every system can use |
| Commands of ours | the image has no `/usr/local`, where `xdg-open` and the others are put in other machines: they go to a folder in `/run`, which the session puts at the end of the `PATH` |
| IDs for containers | `hide setup` gives the user those from 100000 on. On Linux a machine has 65,536 in all, so `own/etc/subuid` and `subgid` are written with a range that is there, which `setup` leaves alone |
| `hidecore ssh` | not offered until hideOS has a server. It needs one that takes a connection as its input and output, and no port |

A session of ours is not one of hidelogin's. We make what a login would: `/run/user/ID`, for that user
alone, and a cgroup that is theirs. `oxinit --user` is started with the first session of a user and ended
with the last, by SIGTERM: tried, all it had started was gone within 0.1 s. Its cgroup has to be new each
time and have nobody else in it. With one more process there, or one that an earlier `oxinit --user` left
divided, it runs without cgroups and refuses services that have limits. So hideCore's own process that
waits for a session stays outside of it.

What a session leaves is as in the other machines: closing the window ends what ran in the background, and
what was started with `nohup` or `setsid` stays.

### 4. Light: where the image comes from, and updates

- **A light image is hideOS's to publish**, without kernel, firmware, modules, and with a `default` target
  that asks for nothing that only a computer has. None is planned yet: whether there is one is the owner's
  to say. Taking the full one and leaving 1,131 MB of it out
  would work, at 1,253 MB of download for 328 MB. So light machines wait for that image.
- **It is had like the others'**: the tag is resolved over TLS to a digest, every byte is checked against
  it, and the digest is kept with the machine. When hideOS signs its images, the signature is checked with
  a key that hideCore carries, and an image without one is refused from then on.
- **An update** is another digest behind the machine's channel. hideCore looks for one when the page is
  opened, at most once a day, and says so on the machine's line. It is loaded beside the one that runs and
  is there at the machine's next start. The one before stays until the next update, and *Go Back* starts
  it again. What happens to `/etc` is in 2.
- `hideupd` does not run in a light machine: it would update a disk that is not there.

### 5. Whole: a virtual machine beside the engine's

What `hidecore-platform` has to learn, which has one kind of VM today, with a Linux kernel and no screen.
Boot, disk, screen, keyboard and pointer were tried; the rest is by Apple's documentation as we know it:

| | With Virtualization.framework |
|---|---|
| Boot | `VZEFIBootLoader`, with a file of its own for the firmware's variables (macOS 13) |
| Disk | a sparse file of 64 GB unless chosen otherwise, which takes only what is in it |
| Screen | `VZVirtioGraphicsDevice`, shown by `VZVirtualMachineView`. hideCore says the size: the window's in points, and every pixel only when the user asks for *Sharper, and slower* |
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
- **Installed without questions**, by hideOS's own installer. hideCore fetches it, unpacks it and starts the
  new computer with it as a second disk, read-only, beside its own empty one. The two talk over a console
  port of the virtual machine, `os.hide.Install1`, with one JSON object a line: the installer says
  which disks there are, hideCore names the empty one, and then it hears how far it is, until the
  computer turns itself off. The window stays hidden, unless the installer asks on its screen because
  nobody answered it. Off without having said `done` is not installed, and then nothing is left of it. The
  first start asks what a new computer asks (`hidesetup`). A ready disk was not chosen: every copy would
  have the same identity and the same key.
- **hideOS names its image in a JSON file** at one address: the version, the processor, where the packed image
  is, its size and checksum, and those of what is in it. hideCore asks there when the user makes a
  computer, takes the download up again where the line broke, and checks both.
- **Its disk is not encrypted by hideOS.** Without a TPM it would ask for the password at every start. The file
  is as safe as the Mac's disk, which FileVault encrypts.
- **What it proves is less than on a computer.** The framework's firmware checks no
  signature and has no TPM. Then the kernel image is not refused when it was changed
  from outside, and the disk opens with a passphrase and not by itself. Inside, everything from the
  kernel on is as on a computer: the read-only system, the updates and the three tries. The app says that
  the Mac's owner can change it.
- **The desktop is drawn by the processor**: the framework's graphics have no 3D for Linux. On the Intel Mac
  that is good enough for windows, text and settings, and not meant for video or games. The form says so.
- **Turning off** is the power button. If hideOS has not ended after a minute and a half, as at its login
  screen today, the app asks before it cuts the power.

*Considered:* QEMU, which has Secure Boot, a TPM and 3D. It is GPL, large, and slower to maintain, for a
second virtual machine next to the one we have. *The desktop of a light machine in a window*, by the way
that single programs are to be shown: worth a look after those exist, and it is not hideOS as a computer.

### 6. What hideOS and oxinit have to have

| | For | Whose |
|---|---|---|
| An image without kernel, firmware and modules, by channel, with a target for it | Light | hideOS |
| Images for aarch64 | Macs with Apple silicon, both kinds | hideOS |
| `READY=1` to the `NOTIFY_SOCKET` that oxinit itself was started with | Light | oxinit |
| The kernel options that containers need, on aarch64 | Whole, with hideCore or Docker inside | hideOS |
| An SSH server, off until asked for, keys only, that can serve one connection from its input | `hidecore ssh`, reaching it from elsewhere | hideOS |
| A signature on the image, and the key | Light | hideOS |
| Its installer as an image, published, with the file that names it. *Published since version 132* | Whole | hideOS |
| An agent for the clipboard and the window's size | Whole | hideOS |

### 7. What is tried first, in this order

Each can end it or change it, and none needs code in the app:

1. **oxinit as a machine's init**: the published Minimal, unpacked without firmware and modules, in a
   machine's namespaces with its own user IDs. Is it up, does it stop within its grace, does `reboot` come
   back? On Linux first, then in the VM.
2. **The two folders**: a start with the system read-only and `etc` filled from the image, and a second
   image digest over the same ones.
3. **A session without `su`**: zsh, its history, a program in the background, what is left after it.
4. **EFI boot of hideOS on the Intel Mac**, to a login, with the screen in a window: does it start, how fast
   is the desktop, what does an idle one cost? The answer decides on Whole.
5. **The firmware's limits**: is a changed kernel image refused, is there a TPM?
6. **The same on Apple silicon**, once there are images for it.

1 to 3 were run on Linux and work, with what they changed above. In the VM they are still to do. 4 and 5 were
run on the Intel Mac: Whole is offered there. For 6 there are images since hideOS 168, and it is
offered there too: nobody has run it yet.

1 to 3 lead to light machines, which are accepted after them, and 4 and 5 to whole ones, likewise. They do
not wait for each other. What was run and seen is written in [spikes](../spikes/).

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
