# 0011. The guest system: a read-only EROFS image, with Docker in a system container

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

The M1 guest was a kernel and an initramfs holding only the agent. Docker
needs a userland: `dockerd`, `containerd`, `runc`, `iptables`, CA
certificates, and something to configure the network. The architecture asks
for a read-only base image replaced whole on update, a persistent data disk,
and environments as system containers ([ADR 0005](0005-one-vm-many-environments.md)),
with Docker answering within a second of a cold boot
([ADR 0010](0010-memory-comes-back-by-stopping.md)).

## Decision

**The base image.** The guest boots straight from `base.img`, an EROFS image
(LZ4-compressed, read-only) on the first virtio disk: no initramfs. It holds:

- Alpine Linux's userland (`alpine-baselayout`, `musl`, `busybox`, `iptables`,
  `e2fsprogs`, `ca-certificates`), installed for the target architecture with
  Alpine's own `apk`, which verifies every package's signature;
- Docker's static release (`dockerd`, `containerd`, `runc`, the shim, `tini`
  as `docker-init`), pinned by version and checksum;
- `hidecore-guest`, the agent, as `/sbin/init`.

The kernel mounts it as `/` (`root=/dev/vda rootfstype=erofs ro`) and runs the
agent as PID 1. The agent lays an overlay with a tmpfs upper layer over the
whole root, moves into it (`pivot_root`) and runs itself again from there.
Nothing written survives a reboot, on purpose: the system is the image.

What the guest needs before the daemon is there comes on the kernel's command
line: the shares (`hidecore.share=TAG:PATH`, mounted at the same path as on
the Mac) and the data disk's device.

**The data disk.** `data.img` (ext4, sparse, with discard) on the second disk
holds all state: Docker's images, containers and volumes, and later the
machines. Updating hideCore replaces `base.img` and never touches it. The
daemon makes it as an empty sparse file, since macOS cannot make ext4; the
agent formats it on first boot, and only a disk whose first MiB is all zeros,
so nothing written is ever formatted over.

**Network.** The agent brings up the loopback and `eth0` and supervises
busybox's `udhcpc`, which takes the address and DNS servers from
Virtualization.framework's NAT and renews the lease. It runs in the VM's own
network namespace, so the configuration belongs to the guest system, not to
an environment. `udhcpc` replaces `/run/network/resolv.conf` when the servers
change, and `/etc/resolv.conf` is a link to it, in the VM and in every
environment (which sees `/run/network` read-only).

**The docker environment.** `dockerd` runs in a system container the agent
starts: new mount, PID, UTS, IPC and cgroup namespaces, its own cgroup, and
the VM's network namespace (Docker manages its bridges and NAT on the VM's
interface, and the agent reaches published ports directly). Its root is an
overlay on the same base image with a tmpfs upper layer; Docker's state is
bound from the data disk, and its `/run` is a folder of the VM's, so the
agent reaches `docker.sock` without entering it. Linux machines (M5) are more
system containers of the same kind, from their own root filesystems on the
data disk.

An environment is two processes, both the agent's binary. The launcher, a
supervised service of the agent, enters the namespaces, builds the root and
starts the init, the environment's PID 1, which reaps and supervises
`dockerd`. After `unshare(CLONE_NEWPID)` the kernel refuses the launcher new
threads, so it waits for the init and passes a stop on with one thread. The
init dies with the launcher (a parent-death signal), and a new launch first
kills whatever is left in the environment's cgroup (`cgroup.kill`) before it
removes the old state: an overlay in use never loses its upper layer.

**Supervision.** As PID 1 the agent reaps every process. One reaper collects
all exits and hands those of supervised services (`udhcpc`, environments) to
their supervisors, which restart them with a backoff. No other code waits on
children.

**Unsafe code.** Entering namespaces needs `unshare`, which rustix marks
unsafe (only because of `CLONE_FILES`), and setting the init's parent-death
signal needs code between `fork` and `exec`. Both live in one small module of
the guest, `crates/hidecore-guest/src/sys.rs`, the only other place besides
`hidecore-platform/src/macos/` where unsafe code is allowed.

## Alternatives considered

- **Keep the initramfs and add Docker to it:** the whole userland would be
  unpacked into memory at every boot and kept there.
- **A Debian or Ubuntu base:** several times larger, for nothing the guest
  uses.
- **`dockerd` directly on the guest system:** rejected in ADR 0005; machines
  would need a redesign.
- **A DHCP client in the agent:** possible, but `udhcpc` is small, proven and
  already in the image.

## Consequences

- The image ships GPL software (Linux, busybox, iptables, e2fsprogs): its sources are
  Alpine's `aports` at the pinned release and kernel.org's tarball, named in
  `guest/README.md`. hideCore's own code stays MIT or Apache-2.0.
- Alpine packages follow the 3.25 branch, so a rebuild can pick up security
  updates; every image records the exact package versions it contains.
- `guest/build-base.sh` replaces `build-initramfs.sh`; the spike and the QEMU
  boot test boot the base image.
