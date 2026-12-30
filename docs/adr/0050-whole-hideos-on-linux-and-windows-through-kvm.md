# 0050. A whole hideOS on Linux and Windows runs in QEMU, with KVM

- **Status:** Proposed
- **Date:** 2026-12-30

## Context

hideOS is to be usable in hideCore on every computer that hideCore runs on: Macs with Intel and with
Apple silicon, Windows and Linux. [ADR 0042](0042-hideos-is-a-machine-light-or-whole.md) has two kinds. The light one,
on hideCore's own kernel, is the same everywhere and waits for its image. The whole one, a computer of its own
with its desktop in a window, was for Macs only, because only there hideCore has a virtual machine of its own to
give, and because Linux has good programs for such things. That it has them does not help who wants hideOS where
the other machines are. So this takes that limit away.

What there is to build on:

- hideCore's part of a whole computer is not a Mac's: its folder, its installer, the orders and answers between
  the daemon and the program that has the machine and its window, the pages and the command line. Only that
  program, `hidecore-computer`, is.
- Linux has KVM. In WSL 2 on Windows 11 it is there as well, as a virtual machine within one, and hideCore
  already opens it to containers there ([ADR 0041](0041-virtual-machines-in-containers-and-machines.md)).
- A Mac with Apple silicon needs nothing new of hideCore: Virtualization.framework is the same. It needs
  hideOS for ARM.

## Decision

### 1. One program more, and it runs QEMU

`hidecore-computer` gets a second form, for Linux and for hideCore's box on Windows. It speaks to the daemon as the one
on the Mac does, starts QEMU with KVM, and ends with it. The machine gets what it gets on a Mac: UEFI, virtio
disks, network, graphics, sound, console and the port `os.hide.Install1`, a USB keyboard and pointer. So hideOS
needs no other image, and its installer works without a change.

QEMU is started as a separate program and is not linked with ours. ADR 0042 refused it for Macs, where it would have been
a second one beside the framework's. Here there is no first.

- **On Linux it is the distribution's own** QEMU and firmware (OVMF), which the distribution keeps safe. The
  packages recommend it. Without it, *New Machine* says which package is missing, as hideCore does with other
  things that need a password.
- **On Windows it is in hideCore's distribution,** fetched when the first hideOS is made and not before: who has no
  hideOS pays nothing for it. It comes with its license and the place of its source.

### 2. The window is hideCore's

QEMU shows nothing by itself. It gives its screen to `hidecore-computer` on a socket that only the user can open, and the
window is drawn by hideCore, with the same title, menu and behavior at closing as on a Mac. On Windows the socket's
other end is on the Windows side, by the way that everything else goes there. No port is opened.

### 3. Who can have it

A computer with an x86-64 processor whose `/dev/kvm` opens. Where it does not, *New Machine* leaves hideOS there and
says why: virtualization is off in the firmware, the user may not open the device, or Windows 10, whose WSL has none.
Without KVM it would be too slow to be of use, so it is not offered then.

### 4. What is tried first

Each can end it or change it:

1. **hideOS 132 in QEMU with KVM on Linux**, with exactly these devices: the installer without a question, the
   login, turning off there.
2. **The same in WSL 2 on a Windows computer**: does it start, how long does it take, and how fast is a key
   answered and a window dragged? The Intel Mac without 3D is what it is measured against: 14 ms and 29 frames a
   second at 1440 × 900.
3. **The screen on the socket**, drawn in a window of ours: which of QEMU's ways (its D-Bus display or VNC) is
   quicker, and what an idle desktop costs.
4. **Memory on Windows**: WSL has half of the computer's at the most as installed, and Docker is in there too.

If 2 is too slow, Windows gets QEMU as a Windows program, with Windows' own hypervisor. That needs a Windows feature
turned on and a restart, and a second build to keep, which is why it is not the first choice.

## Alternatives considered

- **cloud-hypervisor.** Small, in Rust, and made for servers: it has no screen of its own.
- **crosvm.** In Rust, with graphics, and safer by its design. Hardly any distribution has it, so hideCore would build
  and mend it itself, for one kind of machine.
- **libvirt.** One more service, with rules of its own about users and networks, to start one program.
- **Hyper-V** on Windows. Not in every edition, asks for an administrator, and nothing of it could be used on Linux.
- **The light kind with a desktop in a window**, once Linux programs have windows everywhere
  ([ADR 0040](0040-linux-programs-have-windows-of-the-computer-s.md)). Cheaper in memory, and worth trying later. It is not
  hideOS as a computer: no seal, no boot, no updates of its own.

## Consequences

- Whole computers are no longer a Mac's only, and what is built for them on one system is wanted on the others.
- QEMU's faults become ours to follow on Windows, where we bring it.
- The memory of a whole computer is taken as long as it runs, on every system. *New Machine* says how much.
- hideOS still has to be published for ARM before a Mac with Apple silicon has either kind.
