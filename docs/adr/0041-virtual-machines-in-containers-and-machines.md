# 0041. Virtual machines run in containers and machines where the processor allows it

- **Status:** Accepted
- **Date:** 2026-12-24

## Context

Some programs start virtual machines of their own: Android's emulator, tests of operating systems and of
their installers, Firecracker, QEMU. They use KVM, the kernel's part for it, through the device `/dev/kvm`.
Without it they emulate a processor, which is many times slower, or give up.

A container on Linux and Windows gets the device when it asks for it, as with any Docker
(`--device /dev/kvm`, [ADR 0028](0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md)). Missing are
Linux machines, and Macs.

### What Macs can do

- Virtualization.framework lets a VM have virtual machines of its own from macOS 15 on, and says itself whether
  this Mac can (`isNestedVirtualizationSupported`). Others report that this takes an M3 or newer
  ([UTM](https://github.com/utmapp/UTM/issues/6700), which has it on for Linux where it can).
- On Intel, macOS offers it to nobody.
- The guest's kernel on ARM needs KVM built in. Ours has none.

### What was tried

On no Mac. The way it was done is in [the spike](../spikes/nested-vms.md).

- Our kernel for ARM with KVM is 0.8 MB larger, 11.2 instead of 10.4 MB, and takes 1 MB more of memory. It
  started as fast. In an emulated computer whose processor allows it, a VM ran inside of the guest.
  Where the processor does not, the kernel says so in one line, and there is no `/dev/kvm`.
- On Fedora, a machine that was given the computer's `/dev/kvm` ran a VM, as its user and as its root. There the
  device is open to every user (0666).
- With the device open to its owner and group only (0660), as Debian has it, the machine was refused. Its users
  are in a range of IDs of their own ([ADR 0031](0031-on-linux-a-machine-has-ids-of-its-own.md)), and are others
  to the computer.

## Decision

### 1. A container gets it when it asks, on every system

`--device /dev/kvm`, or `devices:` in Compose. Nothing of ours is added to that. A container that does not ask has no
such device, and cannot make one.

### 2. A machine gets it by a switch, which is off

- **"Virtual machines"** beside the machine's other choices, `hidecore machine set NAME virtual-machines on` and
  `--virtual-machines` when it is made.
- **Off at first,** for every machine. KVM is a large part of the kernel, and who speaks to it speaks on Linux to
  the computer's own. Few need it, and those know that they do.
- **It counts from the machine's next start,** since devices are put in place then. The app says so, and offers to
  start it again.
- In the machine the device is open to every user, as on Fedora: the choice was made for the whole machine.
- Where this computer cannot, the switch is not to be turned on, and says which of the reasons in 3 and 4 it is.

### 3. On Macs the VM may, wherever the Mac can

- **The daemon asks the framework, not a list of models,** and turns it on for our VM. macOS 14 does not know the
  question, and asking it there raises an exception, so it is first looked up whether it can be asked
  (`respondsToSelector:`).
- **The user is asked nothing.** It gives nothing to anybody: the device is in the guest, and 1 and 2 say who
  gets it. A setting that needs a new start of everything, for something that a Compose file asks for, would be found
  after an hour's search.
- **Unless it costs those who never use it.** On the M5, with it and without: the time to start, memory and
  processor with nothing running, going to sleep and waking, and a build. If one of these gets worse so that it can be
  told from chance, it becomes a setting that is off, and `hidecore status` and the page of a container that failed for
  lack of the device name it.
- **The kernel for ARM gets `KVM`.** The one for Intel does not.
- In the guest the device is the VM's own, and the agent makes it for everybody, 0666.

### 4. On Linux the computer's device stays as it is

hideCore changes neither its owner nor its mode, as ADR 0028 has it. So a machine can have it where the system opens it
to every user, which is systemd's own default and Fedora's, and not where it is for a group only, as on Debian.
There the switch says what an administrator would do, and that this opens it to every user of the computer:

```bash
echo 'KERNEL=="kvm", MODE="0666"' | sudo tee /etc/udev/rules.d/99-kvm.rules
sudo udevadm control --reload
sudo udevadm trigger --name-match=kvm
```

This is not among the things that hideCore offers to do with a password. It concerns the other users of
the computer, and not only this one.

### 5. On Windows our distribution's own is opened

The box has a device of its own there, made in our distribution
([ADR 0033](0033-on-windows-the-box-runs-in-a-wsl-distribution.md)). It is for the box's root only, and becomes 0666.
Nobody but the box reaches it, so containers get it as before.

## Alternatives considered

- **On for all machines.** Less to know about. But a machine is also where people try what they do not trust.
- **Passing an open device to the machine,** opened by the daemon as the user, so that its mode does not matter. Programs
  open it by its name, and none was found that takes it otherwise.
- **An access list with the machine's group,** by an administrator, for each machine. It keeps the other users out.
  It is gone after each start of the computer, unless a rule of udev's sets it, which would have to know our machines.
- **Mapping the user into the machine,** as one of its own users. It would undo what ADR 0031 is for.
- **A VM of the framework's for each that is asked for,** beside ours instead of within it. It works on every Mac, but not
  for programs that want `/dev/kvm`, which are all of the above.

## Consequences

- Programs that need KVM work in hideCore on a new Mac as on Linux, if the processor's architecture is right: KVM runs
  systems for ARM on a Mac, and none for x86. The guide has to say this first, since many images for Android's emulator are
  for x86.
- The guest's kernel has more in it that can have faults. On a Mac it is reached by who was given the device, and what
  they reach is our VM, not macOS.
- The kernel takes longer to build, and has a part that must be looked at when it is changed.

## Open

1. **An M3 or newer:** all of 3. Whether the VM pauses, sleeps and wakes with a VM running in it, and whether its
   state could still be saved ([ADR 0010](0010-memory-comes-back-by-stopping.md)).
2. **Which Android emulator there is for Linux on ARM.** It was not looked for far enough to say.
3. **How fast it is.** All that ran here ran in emulated computers.
4. **`/dev/vhost-net` and `/dev/vhost-vsock`,** for faster networks and for Firecracker's sockets. Not given until somebody
   needs one.

## In which order

1. Machines on Linux and Windows: the switch, and what it says where it cannot.
2. The kernel for ARM, and the VM's setting, with the numbers of the M5 before it is released.
3. The guide: which programs, and that the architecture has to be the Mac's.
