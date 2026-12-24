# Virtual machines inside of the guest, containers and machines

For [ADR 0041](../adr/0041-virtual-machines-in-containers-and-machines.md), on 2026-12-24. On no Mac, and
not on a real processor either: everything ran in QEMU, which emulated the processor and its virtualization
too. So this says what works, and nothing about speed.

[`tiny-vm.c`](nested-vms/tiny-vm.c) starts a VM with a page of memory that adds 2 and 3, and says what came out.

## The kernel for ARM

Linux 6.18.70 with `guest/kernel/`'s configuration, and the same with `VIRTUALIZATION` and `KVM`, cross-compiled:

| | As it is | With KVM |
|---|---:|---:|
| `Image` | 10,399,752 bytes | 11,216,904 bytes |
| Memory that is left of 1 GB | 1,012,492 kB | 1,011,468 kB |
| From the start to `init`, one run | 838 ms | 748 ms |

QEMU's `virt` with a GICv3, `-cpu max`, two processors, 1 GB, and a disk with `tiny-vm`:

| Kernel | Processor | |
|---|---|---|
| with KVM | with EL2 (`virtualization=on`) | `kvm [1]: VHE mode initialized successfully`, and the VM said 5 |
| with KVM | without | `kvm [1]: HYP mode not available`, and no `/dev/kvm`. It started in 806 ms |
| as it is | with EL2 | no `/dev/kvm` |

## A machine on Linux

Fedora 45 with SELinux, and hideCore changed so that a machine gets `/dev/kvm` among its devices. `kvm_amd` was
loaded with `npt=0`: QEMU does not get to the end with nested pages, on the computer itself neither.

| The computer's `/dev/kvm` | In | |
|---|---|---|
| 0666 | the computer, a container with `--device /dev/kvm` | 5 |
| | a machine with Alpine, one with Debian, each as its user and as root | 5 |
| 0660, `root:kvm` | a machine | `Permission denied` |

Fedora's udev rules have 0666, Debian 13's 0660. In a machine the device belongs to `nobody`, for the computer's
root is nobody there.

A whole Linux in QEMU with KVM, within a machine within an emulated computer, did not get to the end of its start in
100 s, with KVM or without. That is the emulation twice over, and says nothing.

Once hideCore had the switch, the same again on emulated computers:

- **Fedora 45:** no device before, and none in a machine that ran when it was turned on. After its next start a program that
  asks KVM for a VM ran one, as the machine's user and as root. With nested pages, which QEMU does not emulate to the
  end, the computer's kernel panicked a while after a VM had run there. Without them (`npt=0`) it went on.
- **Debian 13,** where the device is for its group: refused, with the commands. After these commands it could be turned on at
  once, without a new start of hideCore.
- **Not on Windows:** there the way to the device was only compiled.
