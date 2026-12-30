# 0046. Linux gets serial ports, and no other USB devices

- **Status:** Accepted for serial ports, decisions 1, 2 and 4. The rest was dropped on 2026-12-30
- **Date:** 2026-12-25, changed on 2026-12-30

**What was dropped, and why.** This document first proposed other USB devices too: from macOS 27 on, on Windows, and on
Linux (decisions 3, 5 and 6). Each would have worked in another way and with other devices: none on an Intel Mac, some
on Apple silicon, all that a program of others hands over on Windows, and what the computer's rights allow on Linux. A
feature with one name that does something else on each computer is worse than a small one that is clear. So hideCore
gives Linux serial ports, and the app and the guide say that it is serial ports only. The dropped parts stay below
for what was found out.

## Context

Some work needs a device that is plugged into the computer: a board to be flashed over a serial adapter, a debug
probe, a security key, a camera. On Linux a container gets it with `--device /dev/ttyUSB0`. On a Mac and on Windows
Linux runs in a VM, and the device is outside of it.

What follows was read in the makers' documentation on 2026-12-25, unless it is marked:

- **[seen]:** tried for this document, as told below.
- **[reported]:** others say so, and the maker's documentation does not.
- **[unknown]:** nobody was found who says it, and it was not tried.

What was tried on a Mac since is at the end of *Open*. Nothing was tried on Windows.

### What macOS lets an app hand to a VM

| macOS | Runs on | A device that is plugged in |
|---|---|---|
| 14 | Apple silicon, Intel | None |
| 15 and 26 | Apple silicon, Intel | None. The framework has a [USB controller](https://developer.apple.com/documentation/virtualization/vzxhcicontrollerconfiguration) for the VM, and [attaches](https://developer.apple.com/documentation/virtualization/vzusbcontroller/attach(device:completionhandler:)) to it only a disk that [it emulates](https://developer.apple.com/documentation/updates/virtualization) |
| 27 | [Apple silicon only](https://support.apple.com/en-us/127255) | Yes: [`VZUSBPassthroughDevice`](https://developer.apple.com/documentation/virtualization/vzusbpassthroughdevice) |

**So the framework hands no device to a VM on an Intel Mac,** and none will come, since macOS 27 does not run there.

On macOS 27 it goes like this, by [Apple's session on it](https://developer.apple.com/videos/play/wwdc2026/224/)
and the documentation of [Accessory Access](https://developer.apple.com/documentation/accessoryaccess):

1. The app says which kinds of devices it is interested in. When one is there, macOS shows an item in the menu bar.
2. The user chooses in that item that the device goes to the app. **The app cannot ask for it,** and the user can take it
   back there at any time.
3. The app is told, and attaches the device to the running VM. macOS lets go of it. In Apple's demonstration a USB disk is
   unmounted on the Mac by this, and mounted again when it is given back.

What this asks of us:

- **An app in the Dock.** Accessory Access shows its item in the app's name, and "you can only use it from an application
  that implements a UI, that is, one that appears in the Dock"
  ([`AAUSBAccessoryManager`](https://developer.apple.com/documentation/accessoryaccess/aausbaccessorymanager)). Our VM
  belongs to the daemon, a launch agent ([ADR 0013](0013-the-daemon-is-the-app-s-launch-agent.md)). A device
  can be [passed on over XPC](https://developer.apple.com/documentation/accessoryaccess/aausbaccessory/createxpcrepresentation()).
  Whether a launch agent may take it, whether it needs the entitlement too, and whether the device stays when the
  app is closed: **[unknown]**.
- **An entitlement,** [`com.apple.developer.accessory-access.usb`](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.developer.accessory-access.usb).
  It needs a provisioning profile within the app, any paid developer account can have it without asking Apple, and Developer
  ID is among the ways of distribution. An ad hoc build that claims it is killed when it starts. All of this is
  **[reported]** ([findings of a public trial](https://github.com/beriberikix/usb-macos-vm/blob/main/FINDINGS.md)).
- **USB in the guest's kernel,** which has none today.

What works, all **[reported]**: a debug probe in a Linux VM ([the same trial](https://github.com/beriberikix/usb-macos-vm)),
and a flash drive in a Linux VM ([UTM](https://github.com/utmapp/UTM/pull/7877)). What does not: the framework refuses devices
with isochronous endpoints, in so many words ([an issue that quotes it](https://github.com/errantpacket/RhubarbTart/issues/172)).
These are the ones that send a steady stream: most cameras and all sound devices, and iPhones.

### Taking a device from macOS without the framework

A program can take a device from macOS's driver by itself
([`deviceCapture`](https://developer.apple.com/documentation/iousbhost/iousbhostobjectinitoptions/devicecapture)). It needs
either the entitlement [`com.apple.vm.device-access`](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.vm.device-access)
or root. The entitlement is one that Apple grants on request, for apps that run VMs, and developers tell that it is hard
to get **[reported]** ([forum](https://developer.apple.com/forums/thread/857175)). Root would be a helper of ours that runs as
administrator. hideCore has none ([ADR 0006](0006-per-user-daemon-and-helper.md)).

### USB/IP

[USB/IP](https://docs.kernel.org/usb/usbip_protocol.html) carries what is said to a USB device over a stream. The computer
with the device is the server; in Linux a made-up USB controller, `vhci_hcd`, is the client, and Linux's own drivers do the rest.

- **In our kernel** it needs `USB`, `USBIP_CORE` and `USBIP_VHCI_HCD`, and the drivers of the devices. The kernel has no
  modules, so each driver is there for everybody.
- **It needs no network.** A program hands the kernel a connected socket through a file in `/sys`. The comment there says TCP,
  while the code asks only for a stream
  ([`vhci_sysfs.c`](https://github.com/torvalds/linux/blob/master/drivers/usb/usbip/vhci_sysfs.c)). vsock is one, and it works
  **[seen]**.
- **On the Mac it frees nobody from the question above.** The server has to have the device, and for that it has to take
  it from macOS. Linux has a server in its kernel; macOS comes with none **[reported]**.
- What Docker's documentation [describes for Macs](https://docs.docker.com/desktop/features/usbip/) is the client's side. The
  server is a program that the user finds and runs, and the example's keyboard is an emulated one.

**The server may make the device up.** macOS shows a serial adapter that it has a driver for as a file, `/dev/cu.…`. Which
adapters these are on each version is **[unknown]**. A server of ours could open that file as any terminal program does,
and be a standard serial adapter (CDC ACM) towards Linux. Linux then has a `/dev/ttyACM0` with a speed that can be set,
and with DTR and RTS, by which flashing tools restart a board. No device is taken from macOS, and there is nothing to ask Apple for.

The Linux half of this was tried **[seen]**, with a made-up adapter in 100 lines of Python that sends back what it
gets. Fedora 45, Linux 7.2, in an emulated computer, both ends in the same Linux:

| Stream | Device | 1 MB there and back | Speed, DTR and RTS arrived |
|---|---|---|---|
| TCP | `/dev/ttyACM0` | the same bytes | yes |
| Unix socket | `/dev/ttyACM0` | the same bytes | yes |
| vsock (loopback) | `/dev/ttyACM0` | the same bytes | yes |

It came to 0.3–0.4 MB/s with every instruction emulated, which says nothing about a Mac except that 921,600 baud is 0.09 MB/s.
Then with our own kernel, which said the same: see below. The Mac's half was not tried: that the user may open
`/dev/cu.…`, which speeds it takes, and how long one byte takes there and back.

**With our own kernel [seen].** Linux 6.18.70 with `USB`, `USBIP_CORE`, `USBIP_VHCI_HCD` and `USB_ACM`, against the same kernel
without them. `guest/check-docker.sh` and `guest/boot-test.sh` pass with it, on both processors.

| | x86_64, without | with | ARM, without | with |
|---|---|---|---|---|
| The file | 7,005,184 bytes | + 139,264 | 10,539,016 bytes | + 200,704 |
| From the start to the first program, median of 12 | 1.03 s | 1.03 s | 0.76 s | 0.80 s |
| the same, fastest and slowest | 0.93–1.09 s | 0.94–1.15 s | 0.71–0.86 s | 0.70–0.93 s |
| Memory that Linux has to give, of 2 GB | 2,042,860 kB | − 180 kB | 2,043,228 kB | − 192 kB |

The starts were in QEMU with every instruction emulated, with and without in turn. What USB adds is less than one start differs
from the next. How long it takes on a Mac is open.

What more would cost, in the file for x86_64 and in the code and data for ARM, whose file grows in steps of 64 KB:

| More | x86_64 | ARM |
|---|---|---|
| `USB_SERIAL`, which the four below need | 12,288 | 19,208 |
| FTDI | 12,288 | 39,300 |
| CP210x | 8,192 | 13,356 |
| CH341 | 4,096 | 5,076 |
| PL2303 | 8,192 | 13,508 |
| All five | 40,960 | 90,448 |
| A real controller (`USB_XHCI_HCD`, with `USB_PCI`) | 77,824 | 111,988 |

The four are the usual adapters. None is needed for serial ports: towards Linux ours is a standard one, whatever is plugged into
the computer. They and the controller are for whole devices on macOS 27, and none of them is too large for that.

**A port that nobody reads [seen].** The made-up adapter, on the host's side of QEMU's vsock, with a second stream beside it that sends as
much as it can. Four rounds on x86_64 and three on ARM, emulated:

| The other stream meanwhile | x86_64 | ARM |
|---|---|---|
| The port is open and quiet | 123–148 MB/s | 132–143 |
| The port is busy both ways, at 7–8 and 5–6 MB/s | 101–120 | 127–134 |
| The adapter talks, and no program reads the port | 120–169 | 144–149 |
| A program writes, and the adapter takes nothing | 126–161 | 137–143 |
| The same, and nobody on the host reads the port's stream | 123–161 | 136–148 |

- The other stream was never silent for more than 24 ms.
- **What nobody reads stays with the adapter.** Linux asks a USB device for data. When no program read the port, it asked for 29 to
  49 KB more, and then for nothing.
- **What the adapter does not take is little:** Linux gave it 64 KB in 16 writes, and let the program wait. So the daemon can always
  read the stream at once, as ADR 0019 wants it, and needs no more than that much memory for it.
- One byte there and back took 0.9 ms on x86_64 and 1.3 to 2.1 ms on ARM. The port was there 0.4 to 0.5 s after the attach, and gone
  0.02 s after the detach. All bytes were the same, also after each of the stops.

**The adapter in Rust [seen].** `crates/hidecore-usb` took the place of the Python program, and `guest/usb-test.sh` tries it against
our kernel on both processors: 4 MB there and back are the same bytes, also after the port was opened and closed 200 times. Speed,
stop bits, DTR, RTS and a break arrive. With nobody reading, and with an adapter that takes nothing, the other stream goes on at 100 MB/s
and more. That adapter is given 20 KB, since it names smaller packets than the one in Python did. Its made-up port sends about
1 MB/s, emulated, which is eleven times 921,600 baud.

**Through the daemon and the agent [seen].** The same script then boots the whole guest, and the daemon's own code gives it ports:

- `/dev/serial/by-id/usb-…-if00` is there with the port, and gone with it. When the daemon's connection is cut, both are gone, also while
  a program writes to the port, and the port can be given again. So it is after 20 cuts in a row, some before Linux knew the device.
- When Linux lets go of the device, the daemon hears it. Two ports at once do not touch each other.
- By hand, on x86_64: `docker run --device /dev/serial/by-id/usb-…-if00:/dev/ttyUSB0` gives an unprivileged container the port, and what it writes
  comes back. Only root may open it there, so far: the file has no group.

QEMU's vsock does not have the fault that ADR 0019 is about, so this says what a port leaves in the queue, and not what
Virtualization.framework does with it.

### Windows

Microsoft [documents one way](https://learn.microsoft.com/en-us/windows/wsl/connect-usb): the open source program
[usbipd-win](https://github.com/dorssel/usbipd-win), which is a USB/IP server for Windows.

- Its installer needs an administrator, and adds a service, a driver and a **firewall rule that lets the local networks reach the
  service**.
- A device is shared once, by an administrator (`usbipd bind`). This lasts over restarts.
- It is attached without one (`usbipd attach --wsl`), each time that it is plugged in or that WSL starts. Windows does not
  have it meanwhile. **Every distribution sees it,** the user's own too, since all run in one VM.
- WSL's kernel has the client, and drivers for serial adapters, disks, cameras and sound, as modules
  ([its configuration](https://github.com/microsoft/WSL2-Linux-Kernel)).

### Linux

The device is there already. Two things are in the way:

- **Our box has a `/dev` of its own** with a few devices in it, bound when the engine starts
  ([ADR 0028](0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md)). One that is plugged in later is not there.
- **Who may open it.** systemd's rules give [serial ports to the group `dialout`](https://github.com/systemd/systemd/blob/main/rules.d/50-udev-default.rules.in),
  and to the user at the screen [cameras, sound, security keys, smart card readers and some more](https://github.com/systemd/systemd/blob/main/rules.d/70-uaccess.rules.in).
  Serial adapters are not among these. A container's processes do not keep the user's groups, and a machine's users have IDs of their
  own ([ADR 0031](0031-on-linux-a-machine-has-ids-of-its-own.md)). It is the same as with `/dev/kvm`
  ([ADR 0041](0041-virtual-machines-in-containers-and-machines.md)).

### What a user may lose

- **What is on a disk.** Two systems must never have one file system at a time. macOS lets go of a disk before the VM gets it.
  The other way is the danger: the VM stops, the device is taken back in the menu bar, or the cable is pulled, while Linux has
  something to write. Apple [warns](https://developer.apple.com/documentation/virtualization/vzdiskblockdevicestoragedeviceattachment)
  of a guest that destroys a disk's data for good, where it hands over disks another way.
- **Keyboard and mouse.** Handed over, they are gone from the Mac. Without another pair the user cannot take them back.
- **A device half written.** Firmware that is being flashed when hideCore puts the VM to sleep
  ([ADR 0010](0010-memory-comes-back-by-stopping.md)), or when the Mac sleeps. A VM that is stopped and continued sees the
  device pulled and plugged in again **[reported]** (UTM).
- **The security key** while a site on the Mac asks for it.
- **Safety.** A privileged container reaches every device in the VM, not only the one it was started for.

## Decision

### 1. Off until the user turns it on

**USB devices** in Settings, off. Off, hideCore says to macOS that it is interested in nothing, so there is no item in the menu
bar, no controller in the VM and no *Devices* in the sidebar. On, *Devices* lists what is plugged in, and who has it: this computer or
Linux.

### 2. Serial ports, on every Mac, by a made-up adapter

- *Devices* lists the Mac's serial ports. One is given to Linux with a button, and taken back with it. hideCore remembers it
  and gives it again when it is plugged in.
- The daemon opens `/dev/cu.…` only while a program in Linux has the port open, so the Mac's programs have it the rest of the
  time. When one of them has it, the adapter is pulled out of Linux, and *Devices* says why.
- It speaks USB/IP to the guest over vsock, in Rust and written from the kernel's documentation. No line of the kernel's or of
  usbipd-win's code is used: both are under the GPL.
- **The daemon reads that stream at once, always, whatever the port does.** What the port has not taken waits in the daemon, and what Linux
  has not asked for stays in the port. It holds at most 64 KB for each direction. Linux as we know it needs 20 KB: its
  driver has 16 writes of 20 packets on the way, and the adapter says that a packet has 64 bytes. Who sends more, or what
  no serial adapter is ever sent, is hung up on: the port is gone from Linux, and nothing else is.
- **The kernel never has the connection to the computer itself.** The agent gives it one end of a local socket, and carries what goes
  through it as every stream is carried ([ADR 0019](0019-every-stream-has-its-own-flow-control.md)). So nothing that the kernel
  leaves unread waits on vsock. The agent hears when the stream ends, whichever side ended it: the device then leaves Linux, and its name
  with it. It also goes when the daemon crashes.
- **A device that Linux has not made a port of within 20 seconds is let go of.** Linux asks one new device after the other what it is, so one
  that does not answer holds up the next.
- **Linux says that a program has the port open by asking for the adapter's notes.** Its driver begins with that when the port is opened,
  and takes it back at the close. DTR does not tell: flashing tools lower it with the port open.
- **A port is told apart by its serial number, and one without by where it is plugged in,** which macOS says in the name of its file. So a
  second adapter of the same kind does not go to Linux in the place of the first, and the first has to be given again at another socket.
  Two that say the same of themselves have two names in Linux, the second with `-2` at its end.
- **It is opened for hideCore alone,** or two programs would each get half of what comes. What macOS has for its own ends, and ports that did
  not come by USB, are not listed.
- It is the first step because it asks nothing of Apple, works on Intel, and is what boards need most.

### 3. Dropped: other devices, on macOS 27 and later, by Accessory Access

- **The user hands the device over in macOS's own menu.** *Devices* says so where the button would be, since no app can do it.
- The app passes the device to the daemon, which attaches it. If a launch agent cannot have it, this step waits for another
  decision; the VM does not move into the app for it.
- **Disks, keyboards and mice are not asked for.** If one is handed over all the same, hideCore does not attach it, and says why. A
  disk's files reach Linux as a shared folder, with macOS doing the writing.
- **On older systems, and for cameras and sound, *Devices* says that this Mac cannot,** and which macOS can. It never
  offers what fails.

### 4. In Linux it has a name that stays

`/dev/ttyACM0` becomes `/dev/ttyACM1` when two boards are plugged in the other way round. The agent makes the links that udev makes
elsewhere, `/dev/serial/by-id/…`, with `-if00-port0` for the adapters that have a driver of their own there, though ours is a standard
one. So `--device /dev/serial/by-id/…:/dev/ttyUSB0` in a Compose file works on a Mac and on Linux alike.

- **A container** gets it when it asks, as with any Docker, and has to be started again after the device was unplugged. Its ordinary user may
  open it too: the file is open to all in the VM, since the user gave it to Linux, and who runs containers there is root anyway.
- **A machine** gets those chosen for it, by the names that they have in Linux, and only those: also while it runs, as they are
  plugged in and pulled out. Its users may open them. They are in `/dev/serial/by-id`, a folder that the machine's root cannot write to.
  The agent mounts each port there, on a folder of the VM's that the machine's own mount follows. The choice is on the machine's page and
  in `hidecore machine set NAME devices …`, and gives the port to Linux too. It stays while the port is away. *Devices* and
  `hidecore device list` say for which machines a port is.
- **While Linux has a device, the VM does not go to sleep,** and `hidecore status` names the device as the reason. A stop that the
  user asks for says which devices it takes away.

### 5. Dropped: on Windows, with usbipd-win if the user has it

*Devices* lists what usbipd-win knows, and attaches and detaches. Where it is missing, a button installs it from its maker's own package,
and says before that it opens a port to the local networks. Sharing a device is a button too, and Windows asks for the administrator.
hideCore does not ship it. *Devices* says that all of the user's distributions see the device.

### 6. Dropped: on Linux the box sees what is plugged in, and changes no permissions

The box gets new devices while it runs. Whether a container may open one is the computer's to say, as ADR 0028 and 0041 have it, and
*Devices* names the rule that an administrator would add.

## Alternatives considered

- **Root on the Mac, to take any device from macOS on any version.** A program of ours that is administrator all the time, for
  something that few need. A fault in it would be a fault with every right on the Mac.
- **Asking Apple for `com.apple.vm.device-access`.** It would bring devices other than serial ports to Intel and to macOS 14 to
  26. It is worth a request, which costs nothing. Nothing here may depend on the answer.
- **A terminal in Linux that is joined to the Mac's port,** without USB. Simpler, but such a terminal has no DTR and RTS, and
  its speed means nothing. Flashing tools need both.
- **The port over the network** (RFC 2217). Only programs that know of it can use it, and it is one more port that listens.
- **A disk through the framework's own disk attachment,** which exists since macOS 14. By default only root may open the disk, and
  the danger is the one told above.
- **Our own USB/IP server on Windows.** It would need a driver, signed by Microsoft. usbipd-win has it.

## Consequences

- Boards can be flashed from a container on any Mac that hideCore runs on, if step 2 holds on a real one.
- An Intel Mac never gets more than serial ports, and no Mac gets cameras by this. The guide says so first.
- The kernel grows by USB, for those too who never use it: 0.14 MB of 7.0 on Intel, 0.2 of 10.5 on ARM, and under 0.2 MB of
  memory. The drivers of the makers' adapters come with step 3, which is the first to need them.
- The release needs a provisioning profile in the app from step 3 on, and it runs out one day: the release script has to check it.
  Development builds go without the entitlement, and so without step 3.
- The made-up adapter reads what the VM sends. It is one more door from Linux to the Mac, and gets the limits and tests that
  the others have.

## Open: to be tried on a real Mac before this is accepted

On the Intel Mac and on an M5, with a serial adapter and a board that can be spared:

1. Whether the daemon, as a launch agent, may open `/dev/cu.…`, whether macOS asks the user something, and which
   adapters macOS shows there without a driver from their maker.
2. Whether our kernel's `vhci_hcd` takes a vsock of Virtualization.framework, and does not hold up the VM's other
   connections ([ADR 0019](0019-every-stream-has-its-own-flow-control.md): a stream that nobody reads stops them all).
   *In QEMU it does, and holds up nothing. The agent now stands between the two, so what is to be tried on a Mac is the whole way:
   with `HIDECORE_TRY_USB=echo`, `endless` or `stuck`, or several with commas, the daemon finds made-up ports plugged in, on any system.
   They are given with the button or `hidecore device give`, as real ones.*
3. Flashing and reading back a board, at 115,200 and 921,600 baud, and restarting it by DTR and RTS.
4. The time to start with USB and without, on a Mac. *The size and the memory are measured above.*

On an M5 with macOS 27, with a signed build:

5. Whether the entitlement goes with Developer ID and notarization, and whether the app then still starts on macOS 14 to 26.
6. Whether the daemon can attach a device that the app was given, with the app open, closed, and only in the menu bar.
7. What happens to an attached device when the Mac sleeps, the daemon is updated, and the VM stops or crashes.
8. Which devices are refused, and with which words: a debug probe, a security key, a camera, a hub.
9. A keyboard and a disk, handed over against the advice: that both come back to macOS whole.

On Windows: whether usbipd-win attaches to a VM in which only our distribution runs. It has none of USB/IP's tools.

**On the Intel Mac, with made-up ports,** the way from a container through the agent to the daemon was tried, on
2026-12-25: what is written comes back; a port that sends without end, or takes nothing, slows neither the copying
of 1 GB from a published port nor a pull; after a `kill -9` of the daemon with the port in use, the next
start has it once. Starting took as long as before, within what it varies by.

It showed one fault. Linux may send the taking back of a command before the command itself: `vhci_hcd` has a
queue for each. The adapter answered that it knew no such command, and answered the command when it came. Linux then
dropped the device, in one of some 1,800 closings of a port with bytes on the way. The adapter now keeps the
taking back until its command is there, and held through 12,500 closings.

A real port, sleep and an M5 are still to be tried.

**Step 2 is built.** `[usb]` in `config.toml` has `enabled` and `given`. *Devices*, its switch in Settings and `hidecore device`
go by it. Tried with made-up ports and with a terminal of the computer in the place of `/dev/cu.…`, never yet with an adapter:

- In QEMU, on x86_64, by `guest/usb-test.sh`, through the code that opens a port, the daemon and the agent. What was written in Linux
  arrived at 460,800 baud, and the answer came back. While Linux had the port closed, another program could open it. When another program
  had it, or it was pulled out, Linux lost it, and the daemon knew why. A terminal has neither DTR nor RTS.
- The pages and the command line on Fedora 45. The Linux of hideCore has no USB there, and they said so. How a port looks that Linux
  has was seen only with an answer of the daemon's that was changed for it.
- Two faults came up, each in one run of a few. The kernel tells of a port a moment before it makes the port's file. The agent took that
  for an error, and gave the device up. It now waits for the file, and gives the port its name once its rights hold.
- The other: a device goes while Linux waits for its answer, and the next one takes its place within five seconds. Linux then
  gives up what it had asked the first, and tells the second. The adapter waited for a command that never came, and Linux for the
  adapter, with all of its USB. The adapter now answers at once for commands from before its time. A test does this on purpose.
- On the Intel Mac, with made-up ports in the whole of hideCore: a container's ordinary user wrote to one and had the answer. Taken back while a
  program had it open, it was gone at once, and the program ended. It was there again, and once, after the switch was off and on, after the
  daemon was started anew and after it was killed. The VM stayed awake while it had a port, and went to sleep after. Of the Mac's own ports,
  for Bluetooth and the like, none was listed.
- A Linux machine with Alpine, in QEMU on x86_64, with a made-up port. Its ordinary user wrote to the port and read the answer: with the port
  chosen before it was plugged in, taken from the running machine and given again, pulled out with a program that had it open, plugged in
  again, and after the machine had started anew.
- The same on the Intel Mac, in the whole of hideCore, with Alpine and with Ubuntu, which has systemd: a machine that had not chosen the port
  saw an empty folder, its root could write nothing there, and the choice held through a new start of the machine and of the daemon.
- A container that was started at once after `hidecore device give` found no such device, three times of three: the command had ended
  when Linux had the device, and not yet its name. It now ends once the agent has given the name. Then it held, six times of six.
- The choice on the machine's page, on Fedora 45, where the daemon's answer was changed for it again: a click gave the port to Linux and
  chose it, one that was pulled out stayed chosen, and one that this computer had taken back could be given again from there.

What macOS says of a real adapter, and whether the launch agent may open it, a Mac with one has yet to say.

## In which order

1. Tries 1 to 4. If 2 or 3 fails, this document is written anew.
2. Serial ports on Macs, with *Devices* and the names that stay.
3. Linux: the box sees what is plugged in.
4. Tries 5 to 9, then other devices on macOS 27.
5. Windows.
