# M2, first part: Docker through hidecored

The guest system of [ADR 0011](../adr/0011-the-guest-system-image.md) running
Docker 29.10.2, reached from the Mac's own `docker` CLI through
`~/.hidecore/run/docker.sock`.

## Conditions

Intel MacBook Pro 2018 (i7-8750H, 16 GB, macOS 15.8), kernel 6.18.70 built
from `allnoconfig`, base image 97 MB, 12 CPUs and 8 GiB for the VM
(`hidecored`'s defaults: all the CPUs, half the memory). Other builds ran on
the Mac throughout (load 4 to 24), so these are development numbers, not
benchmark results: variants were compared by alternating them, and only the
order between them is trusted.

## What works

- `docker version`, `docker info` (which reports "hideCore" and cgroup v2),
  pulling from Docker Hub, `docker run` with the bridge network and outbound
  traffic, from a VM that was powered off: the first connection to the socket
  boots it.
- Published ports: `docker run -p 18080:80 nginx` answers on the Mac's
  `localhost:18080` (IPv4 and IPv6, 2 ms for a page) a second after the
  container starts; `-p 0.0.0.0:…` listens on every interface; the listeners
  close when the container goes. UDP is not forwarded yet.
- Bind mounts work from the home, another disk (`/Volumes`), a symlink
  from the home to another disk, `/tmp` and `$TMPDIR`; a file written in the
  container is on the Mac at once. Sharing the home alone left a project on
  another disk as an empty folder in the container: Docker creates a bind
  source that does not exist.
- A Compose project with a BuildKit build and a Redis service, buildx's
  container driver, and a build from a git URL (git and ssh are in the
  base image now, which grew from 96 to 110 MB) all work through the
  `hidecore` context. A published UDP port echoes on IPv4 and IPv6.
- Stopping the daemon powers the guest off cleanly: the docker environment
  stops `dockerd`, the data disk is remounted read-only, the VM stops.
- A new data disk is an empty 256 GiB sparse file, formatted by the guest on
  first boot; deleting files in the guest gives the space back to the Mac.
- The same boot in QEMU (no Virtualization.framework), on both architectures:
  the Guest workflow waits for the Docker engine to answer.

## Times

| What | Time |
|---|---|
| `start()` to the agent's hello | 1.0–2.2 s |
| Kernel start to the Docker engine answering `/_ping` (guest uptime) | 2.1 s |
| `docker version` from a powered-off VM, through `hidecored` | 2.8–3.7 s, then 2.1–2.5 s (below) |
| `docker version` with the VM up | 40 ms |
| `docker run --rm --network none alpine true` | 0.22–0.45 s |
| The same with the default bridge network | +0.26 s |
| `e2fsck -p` on the data disk at boot | 33 ms |
| In QEMU without acceleration, either architecture: agent, Docker engine answering | 3–6 s, 22–23 s |

The cold start is most of what separates hideCore from the one-second goal
of [ADR 0010](../adr/0010-memory-comes-back-by-stopping.md). The agent has
the system ready 0.42 s after the kernel starts and starts the docker
environment 0.05 s later; `dockerd` then takes 0.5 s on a new data disk and
1.0–1.5 s with state on it. Its debug log shows where:

| `dockerd`'s start, with state | Time |
|---|---|
| Loading `containerd`'s binary from the base image | 0.25 s |
| 118 `iptables` calls, one process each | 0.5 s |
| BuildKit's initialization, mostly its pool of network namespaces | 0.4 s |

Docker's nftables firewall (`--firewall-backend=nftables`, with Alpine's
`nftables`) was no faster: alternated three times each, the engine answered
2.23–2.62 s after boot with iptables and 2.26–2.44 s with nftables, on a Mac
under heavy load. Docker stays on iptables. (In nftables mode Docker leaves
IPv4 forwarding to the system: the agent now turns it on in both.)

### The cold start, measured again

With the daemon as it ships (8 GB, every CPU, five shares), on the Intel Mac
idle (load about 2), from the VM's start to `docker version` answering:

| Step | Time |
|---|---|
| Configuring the VM, then `start()` until it runs | 6 ms, 150 ms |
| From running to the kernel's clock starting (decompression, early setup) | about 0.6 s |
| Kernel: CPUs up, 12 virtio devices probed one after the other, 11 ms each | 0.43 s |
| `init` to "system ready" (root overlay, mounts, `e2fsck`, the data disk) | 0.19 s |
| `dockerd` to the engine answering `/_ping` | 0.84–1.0 s |
| Cold `docker version`, all of it | 2.1–2.5 s |

Memory size shows before the kernel's clock: with 2 GB instead of 8 the agent
answered 0.22 s sooner. `DEFERRED_STRUCT_PAGE_INIT` sets up most struct pages
on threads after boot ("deferred pages initialised in 36ms", in parallel)
and took about 0.1 s off that step. Inside `dockerd`, with state: containerd
up 0.19 s after the start, 183 `iptables` calls over 0.28 s, the engine
answering at 0.84 s.

Tried and left out:

- `driver_async_probe=virtio-pci` probes the devices in parallel, but the
  disks then get their names in any order: the data disk became `vda` and
  the root did not mount.
- A base image without compression (221 MB instead of 113 MB) answered at
  most 0.1 s sooner, within the noise of a loaded Mac.

On the Intel Mac a cold start stays about two seconds: the one-second goal is
measured on the M5, the reference machine, with the first build that runs
there: the desktop app's (M4).

## The data disk's flushes

`docker run` took 1.84–2.07 s with Virtualization.framework flushing the
data disk with `F_FULLFSYNC`, against 0.22–0.45 s with `fsync`; not flushing
at all was no faster than `fsync`. Hence
[ADR 0012](../adr/0012-the-data-disk-is-flushed-with-fsync.md).

## What the console showed missing

`dockerd`'s warnings on the guest's console named what the minimal kernel and
image lacked, all fixed: inotify (`INOTIFY_USER`), conntrack over netlink
(`NF_CT_NETLINK`), an `os-release`, the `docker` group (the socket is now
root's alone: only the agent reaches it). Left as they are: no `nft` tool
(Docker uses iptables), no fs-verity, no IPsec (Swarm's encrypted overlay
networks), no `git` (BuildKit's git sources: to settle with buildx).
