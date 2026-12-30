# 0050. A whole hideOS on Linux and Windows runs in QEMU, with KVM

- **Status:** Withdrawn on 2026-12-30
- **Date:** 2026-12-30

**Withdrawn, and why.** All of this was built or tried, and then taken out before any release. It needed a second kind of
virtual machine, with a window of its own, and another one on each system. That made hideCore larger and slower to
finish, for something that containers and Linux machines do not need. The code, its trials and the spikes named below are in
the branch [`archive/whole-computers`](https://github.com/youhide/hideCore/tree/archive/whole-computers). What follows is the decision as it stood.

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

Three things make the installer and the desktop work as on a Mac, and each was found by trying
([what was seen](https://github.com/youhide/hideCore/blob/archive/whole-computers/docs/spikes/m10-hideos-qemu.md)):

- **The disk has the first place in the order that the firmware starts from, and the installer the second.** OVMF
  starts from nothing that has no place once anything has one.
- **A restart in hideOS is a restart.** QEMU says on its monitor whether the system inside turned itself off or
  began anew. Only the first ends the program.
- **The network is `passt`,** which hideCore already brings for containers under its other name, `pasta`. QEMU's own
  would let the system inside reach what listens only on this computer's 127.0.0.1, by the address 10.0.2.2. On a Mac
  it cannot, and what listens there relies on it. passt is told to give no address for that, and a test asks for
  each that there could be. In hideCore's box on Windows it is the same program, and 127.0.0.1 is the box's.

What listens on **all** of this computer's addresses is reached from inside at those that hideOS does not have
itself, as it is from any other computer in the same network. passt gives hideOS the computer's own main
address, so under that one it finds itself. How the Mac's NAT does this was not looked at.

QEMU is born with the other ends of the sockets that it is spoken to on: its monitor, the network and the
installer's port. They have no name, so nobody else can open them. It may not start programs or gain rights
(`-sandbox`), and the kernel ends it if `hidecore-computer` ends in any way.

**An update of hideCore does not turn a computer off,** as on a Mac. With systemd the program is a service of its own,
`hidecore-computer-NAME`, that is gone once it has ended. At the end of the session systemd tells it, it presses the
power button, and the system inside has 90 seconds. With oxinit it runs in a cgroup beside hideCore's, and
nobody tells it yet that the session ends.

**What goes wrong while it runs is said** in the title of its window, on the page of the machine and to the daemon
(`Now` in `hidecore-core/src/computer.rs`), not only in a log:

- **This computer's disk is full.** QEMU then has the machine stand still, and nothing in it is lost. The window
  shows the last picture dimmed. Every 5 seconds the program tries again, and the machine goes on by itself once
  there is room.
- **Its network has ended.** passt that ends before the machine starts is the reason why it does not start,
  with what passt said. Later, the machine goes on without a network until it is started again.

What the system inside writes on its console comes to the program by a socket and is kept up to 1 MiB, with as much from before
that in `console.old.log`: a system can write without an end, and must not fill this computer's disk with it. On a Mac
it is the same.

QEMU is started as a separate program and is not linked with ours. ADR 0042 refused it for Macs, where it would have been
a second one beside the framework's. Here there is no first.

- **On Linux it is the distribution's own** QEMU and firmware (OVMF), which the distribution keeps safe. The
  firmware is found by the descriptions that distributions install for it, as other programs do. A QEMU before 8.2
  has no virtio sound, and gives the machine another sound card.
  hideCore's packages do not recommend it, or `apt` and `dnf` would bring QEMU to everybody who wants Docker. They
  suggest it, which those only name. *New
  Machine* says in one sentence which packages are missing, by the names that this distribution has for them: QEMU,
  its display over D-Bus where that is apart, and OVMF.
- **On Windows it is in hideCore's distribution,** fetched when the first hideOS is made and not before: who has no
  hideOS pays nothing for it. It comes with its license and the place of its source.

### 2. The window is hideCore's

QEMU shows nothing by itself. It gives its screen to `hidecore-computer` on a socket without a name, and the window is drawn by
hideCore. No port is opened.

**Of QEMU's two ways it is the D-Bus display, not VNC.** Both were measured side by side on the same QEMU
([the numbers](https://github.com/youhide/hideCore/blob/archive/whole-computers/docs/spikes/m10-hideos-qemu.md)). With a guest that answers at once, the picture after a key was there
after 21 ms, and with VNC after 45 ms; each alone, 28 ms and 43 ms. VNC looks for changes at its own pace, and that pace
slows down when nothing happens: at hideOS's login screen after a rest, 330 ms against 1,873 ms. An idle desktop costs
nothing measurable either way. What speaks for VNC is less to carry while everything changes (70 MB against 2,196 MB in 7
seconds of text that runs through), which matters over a network and not within one computer, and that every QEMU has it.
The D-Bus display is a package of its own in some distributions.

The window:

- is a process of its own. If it ends in any way the machine goes on, and *Open Its Screen* makes a new one.
- **Closing it leaves the machine on,** as on a Mac. Its title is the machine's name. It opens in the size that it was closed
  in, and never larger than the screen.
- offers its size to the system inside. hideOS 132 does not follow that yet, so its picture is fitted in, with black around.
- fills the screen with Ctrl+Alt+Enter, and leaves it the same way. There is no menu for it on Linux: the page of the
  machine says so.
- lets go of all keys when the keyboard goes elsewhere. What the user's own desktop takes for itself, such as Super or
  Alt+Tab, does not get in.

It is drawn by the processor, with `winit` and `softbuffer`, on Wayland and on X11. That needs no graphics driver, and only
what changed is drawn.

On Windows this does not go as it is: the D-Bus display hands over file descriptors, which end where WSL does. So the
program in WSL says what it sees in words of ours to a window on the Windows side, as the compositor does for a Mac
([ADR 0040](0040-linux-programs-have-windows-of-the-computer-s.md)). It is the same window: `winit` and `softbuffer` are there
on Windows too, and only the part that speaks to QEMU stays in WSL.

What WSL itself has for Linux windows is not used. They are only seen where WSL was first started from the user's desktop. On
the Windows computer of the trial a scheduled task starts it before that, and no Linux program's window was ever seen there.

### 3. Who can have it

A computer with an x86-64 processor whose `/dev/kvm` opens. Where it does not, *New Machine* leaves hideOS there and
says why: virtualization is off in the firmware, the user may not open the device, or Windows 10, whose WSL has none.
Without KVM it would be too slow to be of use, so it is not offered then.

Each processor has an address of its own that says which installer there is (`computer::feed()`), and it is asked only
where hideCore can run that system. **On Linux hideOS is not in *New Machine* yet:** it comes there once somebody has
seen it with KVM. Until then `HIDECORE_HIDEOS` with that address offers it, to try it.

### 4. What is tried first

Each can end it or change it:

1. **hideOS 132 in QEMU with KVM on Linux**, with exactly these devices: the installer without a question, the
   login, turning off there.
2. **The same in WSL 2 on a Windows computer**: does it start, how long does it take, and how fast is a key
   answered and a window dragged? The Intel Mac without 3D is what it is measured against: 14 ms and 29 frames a
   second at 1440 × 900. *Done, with QEMU started by hand: 7 ms and 52 frames a second
   ([the numbers](https://github.com/youhide/hideCore/blob/archive/whole-computers/docs/spikes/m10-hideos-qemu.md)). So Windows gets it in WSL 2.*
3. **The screen on the socket**, drawn in a window of ours: which of QEMU's ways (its D-Bus display or VNC) is
   quicker, and what an idle desktop costs. *Done, by emulation: section 2.*
4. **Memory on Windows**: WSL has half of the computer's at the most as installed, and Docker is in there too. *Done: 1.3 GB with
   the desktop, and given back when it is off.*

If 2 is too slow, Windows gets QEMU as a Windows program, with Windows' own hypervisor. That needs a Windows feature
turned on and a restart, and a second build to keep, which is why it is not the first choice. There is no passt for
Windows either, so the way to 127.0.0.1 would have to be closed by other means.

Of 1, all but KVM was seen by emulation, with QEMU 8.2.2: the installation, the login, the desktop, turning off and
restarting. How fast it is was not. QEMU 10.2.1 of Ubuntu 26.04 started, showed its screen and had a network, without hideOS
in it.

## Alternatives considered

- **cloud-hypervisor.** Small, in Rust, and made for servers: it has no screen of its own.
- **crosvm.** In Rust, with graphics, and safer by its design. Hardly any distribution has it, so hideCore would build
  and mend it itself, for one kind of machine.
- **libvirt.** One more service, with rules of its own about users and networks, to start one program.
- **QEMU's own network** (`-netdev user`). Nothing more to bring, but it has the hole above, and no switch for it alone:
  `restrict=on` takes the Internet as well.
- **Hyper-V** on Windows. Not in every edition, asks for an administrator, and nothing of it could be used on Linux.
- **The light kind with a desktop in a window**, once Linux programs have windows everywhere
  ([ADR 0040](0040-linux-programs-have-windows-of-the-computer-s.md)). Cheaper in memory, and worth trying later. It is not
  hideOS as a computer: no seal, no boot, no updates of its own.

## Consequences

- Whole computers are no longer a Mac's only, and what is built for them on one system is wanted on the others.
- QEMU's faults become ours to follow on Windows, where we bring it.
- The memory of a whole computer is taken as long as it runs, on every system. *New Machine* says how much.
- hideOS still has to be published for ARM before a Mac with Apple silicon has either kind.
