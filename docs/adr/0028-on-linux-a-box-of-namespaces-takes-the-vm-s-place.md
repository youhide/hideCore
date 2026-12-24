# 0028. On Linux a box of namespaces takes the VM's place

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

M7 brings hideCore to Linux, where the kernel is already there and a VM would
only cost memory. What the VM did besides carrying a kernel still has to be
done by something: it is where our Docker lives apart from any other, what
sleeps when nobody uses it, and what the agent sees as its whole world. The
agent takes for granted that it is PID 1, that `/`, `/run` and the cgroups are
its own, and that the daemon is at the other end of a vsock.

A Linux computer also differs from a Mac in what it already has. Often there is
a Docker, sometimes root is not to be had, and each distribution allows an
ordinary user something else.

### What was tried

Two systems as they are downloaded, in QEMU: Ubuntu 26.04.1's minimal cloud
image (kernel 7.0) and Fedora 45's (kernel 7.2, SELinux enforcing), each with
one ordinary user. About sixty lines of shell, not part of hideCore, put the
guest's own base image in a user's namespaces and ran its `dockerd` there. QEMU
emulated the processor, so only sizes and yes-or-no answers count, not times.

| | Ubuntu 26.04 | Fedora 45 |
|---|---|---|
| A user may make a user namespace | no, until an AppArmor profile names the program | yes |
| `newuidmap`, needed for more than one user ID | not installed (`uidmap`) | there |
| IDs a user may use | 65,536 | 65,536 |
| Controllers handed to a user's services | cpu, memory, pids | cpu, memory, pids |
| Ports from which a user may listen | 1024 | 1024 |
| `dockerd` of our base image, `overlayfs` | works | works, on btrfs |
| `docker run`, with a memory limit and a network | works | works |
| Compose, two services that find each other by name | not tried | works |
| What a container's root writes in the home | is the user's | is the user's |

Also seen to work:

- **Beside another Docker** (Ubuntu): a `dockerd` run by root on the computer
  and ours at the same time, both with a `docker0` at 172.17.0.1, neither
  seeing the other's images. The system one was the same static release with
  our `iptables`, not the distribution's package.
- **Sleeping** (Fedora): idle, the box holds 37 MB. `cgroup.freeze` stops it
  without any CPU time, and it answers again after thawing. `cgroup.kill` ends
  everything in it at once, and Docker comes back with its data.
- **A privileged container** (Fedora) with the computer's `/`, PID and network
  asked for got the box's: it could not make a disk's device, mount one, or
  write the kernel's settings. It did see the user's home, which the box had.
- **The network** through `pasta`, one static program of 1.4 MB, without root.
  Its default makes the gateway's address the computer's own loopback; that has
  to be turned off, or every container reaches what listens only there.

The first piece built on this was then tried on both the same way: `hidecore
start`, the context, Compose, names, ports, limits, sleeping with a volume kept,
a daemon that is killed and comes back with its containers. Names are asked for
through `pasta` at an address of the box's, also where the computer's server is
`systemd-resolved` on its loopback. `scripts/check-box.sh` is what stays of the
trials: a privileged container, the loopback, and 3,000 connections at once.

Not tried: arm64, a real processor's times, other distributions, a system
without systemd, a corporate VPN, and `io` limits.

## Decision

**hideCore runs a Docker of its own on Linux, as the user, in a box of
namespaces with the guest's own base image and agent in it. The box is the VM
to everything above it.**

### 1. Our own engine, beside any other

Its own socket (`~/.hidecore/run/docker.sock`), its own data folder, its own
`hidecore` context, as on macOS ([ADR 0007](0007-coexist-with-other-engines.md)).
An installed Docker is left alone, and `hidecore migrate` copies from it.

*Considered:* using the Docker that is there. It costs nothing to install, and
then hideCore is a window onto somebody else's engine: another version on each
computer, no sleeping, no names, no file events, no hybrid folders, and a
socket that is root on the computer to whoever may open it. Looking at another
engine from the app is worth having some day, as a remote one is; it is not
what hideCore is on Linux.

### 2. As the user, without root

The box has a user namespace: root in it is the user outside, and the other IDs
are the ones `/etc/subuid` gives the user. What that buys is the promise of
hideCore on macOS, that Docker is no way to become root on the computer. The
privileged container above is what it means in practice.

What it costs, and what we do about it:

| Cost | What we do |
|---|---|
| Ubuntu refuses user namespaces to programs it does not know | The package installs an AppArmor profile for our one program. An AppImage asks for it once, through polkit |
| `uidmap` may be missing | The package depends on it; `hidecore start` says so by name |
| Ports below 1024 | Names answer on 7080, as they already do where 80 is taken. A container that publishes 80 runs, and the app and `hidecore status` name the setting that keeps the port from it. We do not change that setting |
| Files of a container's other users belong to numbers the user does not own | The same as with any Docker on Linux, one step further: root's files are the user's, which is the better half |
| 65,536 IDs, fewer than machines are given in the VM | Machines have a range of their own ([ADR 0031](0031-on-linux-a-machine-has-ids-of-its-own.md)) |
| No `io` or `cpuset` limits as systems come | Docker warns and ignores them; nothing of ours needs them |
| Another program for the network | We carry `pasta`, pinned, with its sources ([ADR 0025](0025-licenses-are-read-from-what-is-packaged.md)) |

*Considered:* running as root through a system service. Everything works at
once, low ports too. Every program of the user that reaches the socket is then
root on the computer, silently, and the box is a daemon to audit instead of a
folder to delete.

### 3. The same system inside

The box is built from the base image the VM boots, taken apart into a folder:
a user cannot mount its filesystem. The agent is its PID 1 and speaks the same
protocol, on two Unix sockets in a folder only the user can open, where the VM
has vsock. The daemon sees one more `Backend` whose `connect` opens a socket.

So Docker's version, `runc`, `iptables` and the agent are the same on all
systems, and ports, names, Activity, files and builds are the same code. What
is split off in the agent is only how its world is made:

| | In the VM | In the box |
|---|---|---|
| Root, `/dev`, cgroups | The kernel's, mounted by the agent | Made by the launcher before the agent starts |
| Data | A disk, checked and trimmed | A folder |
| The user's folders | virtiofs | Bind mounts, so file events and owners need nothing |
| Network | `udhcpc` | Made by `pasta` |
| Clock, balloon | The agent's work | The computer's |
| Other processors' programs | The agent's emulator | The same from Linux 6.7 on, which has `binfmt_misc` for each user namespace. Before, the computer's, if it has one |
| End | Power off | The process ends |

The box has the computer's `/dev/kvm`, so that a container with `--device /dev/kvm` runs virtual
machines at full speed; hideCore never changes the computer's device. Whether the container may
open it is the kernel's to say, each time: it goes by the device's mode or an ACL. The group `kvm`
alone is not enough, for a container's processes do not keep the user's groups. Then the device is
there and refuses, and `hidecore status` says so with what changes it.

*Considered:* a box that has the device only where the user may open it, as it was up to 0.6.0. That
was decided once, when the engine starts. At a login on a desktop systemd gives the user the ACL when
the session's screen is shown, and the user's services do not wait for that: on Fedora with KDE and
Debian's permissions the box was there 3 to 4 seconds before the ACL, and its containers had no
`/dev/kvm` until the engine started again **[seen]**. The price is a device that refuses where there was
none, which misleads a program that only looks whether the file is there, as it does with Docker
elsewhere on Linux.

Debian and Fedora make the device when the kernel's module is loaded. Where there is none when the
engine starts, a later one is only in the box from the next start on **[seen]**.

*Considered:* a `dockerd` started straight on the computer by Docker's own
rootless script. Less of ours. It uses the distribution's `iptables` and
whatever else it finds, and has no agent, so all the rest would be written a
second time for Linux.

### 4. The user's systemd starts it

`hidecored` is a systemd user service with `Delegate=yes`, which is what gives
the box its cgroups. `hidecore start`, or opening the app, writes and starts
it, it starts at login unless the user says otherwise
([ADR 0035](0035-hidecore-starts-at-login-unless-told-not-to.md)), and `hidecore stop` takes it away, as on macOS
([ADR 0013](0013-the-daemon-is-the-app-s-launch-agent.md)). It ends at logout,
as launch agents do. Who wants it to stay runs `loginctl enable-linger`, which
may ask for a password.

A daemon that was killed leaves the box's cgroup behind, and the kernel lets nothing start in the
service's own cgroup while that hands controllers on. systemd removes what is left before it starts
the next one. A machine's own system makes cgroups that belong to its users, though, whose IDs are not
the user's ([ADR 0031](0031-on-linux-a-machine-has-ids-of-its-own.md)), and a user's systemd can remove
those only from version 258 on, by asking the system's. So hideCore sees to it itself:

- The service has `DelegateSubgroup=daemon`: `hidecored` starts below the service's cgroup, where it
  moved by itself before, and can also start there after another that was killed. systemd knows this
  since 254. Older ones ignore it with a line in the journal.
- Before it makes a box, `hidecored` removes what is left of the last one. Where that is not the user's,
  the box's launcher does it in a user namespace with the box's IDs, as it deletes the box's files.
- `hidecore start` does the same before it asks systemd, for those before 254, and for a service of an
  older hideCore that is stuck. It finds the cgroup by the service's name in the user's slices, takes
  only the box's in it, and only if no process is in there. Two that start at once wait for each other.

*Considered:* the app as the parent (containers would end with a window), and a
system service (section 2). Without systemd there was nobody to give the box its
cgroups; [ADR 0043](0043-who-starts-hidecored-on-linux.md) has who else can.

### 5. Asleep means gone

With no container running and nobody connected, the box ends: no process and
no memory but `hidecored`'s, whose socket starts it again. This is
[ADR 0010](0010-memory-comes-back-by-stopping.md) without its reason, since
memory comes back to Linux by itself, and it is kept because it is still the
smallest, and because the same rules then hold everywhere. The policy that
freezes idle containers uses `cgroup.freeze`.

## Consequences

- The seam is the `Backend` trait. What macOS does stays as it is.
- The agent gets a second way to start and to listen. Whatever it does to a
  kernel it owns has to ask first which of the two it is in.
- Every release for Linux carries the base system packed, about 90 MB, and the
  first start unpacks it, 226 MB, into the user's data folder. In root's
  folder it would not do: an overlay cannot change files of an ID the box does
  not have.
- Machines (ADR 0023) need more IDs than a user has. Either one range is shared
  among them, and root in one is not kept from another's files by the IDs, or
  the package asks for a larger range in `/etc/subuid`.
  [ADR 0031](0031-on-linux-a-machine-has-ids-of-its-own.md) decides for the second,
  after an escape test.
- Docker looks for a free port in the box, not on the computer. For those it
  chooses itself the box has a range of its own, next to the one the computer
  gives outgoing connections: with the usual one, a port was taken outside in
  the trials and could not be had. For a port that the user names, the app and
  `hidecore status` say so, as on macOS.
- Container data belongs to IDs of the user's range, so a plain `rm -rf` of the
  data folder fails. `hidecore delete` has to do it from inside.
- A hole in the kernel's user namespaces is a hole in the box. It leads to the
  user or to root, where on macOS it led to a VM. The documents have to say so.
- Still to check: a VPN, `host.docker.internal`, start times on a real
  processor, and Arch.
