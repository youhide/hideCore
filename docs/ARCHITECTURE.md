# Architecture

This document describes how hideCore is organized. It changes together with the
code: if a change contradicts something here, update this file in the same
commit. Major decisions, and the reasons for them, live in the
[ADRs](adr/README.md).

## What is built

| Built | Still a design |
|---|---|
| The VM on macOS, its guest and the docker environment | Saving the VM's state on Apple silicon, to give memory back while containers wait |
| On Linux a box of namespaces in the VM's place, without root (M7) | |
| On Windows the same box in a WSL distribution of hideCore's own (M8) | An installer for Windows that is signed |
| The daemon: the Docker socket, published ports, idle stop and freeze, file events | |
| The control API, the CLI, and the desktop app with its item in the menu bar or the tray | The rest of the machines' page (M9) |
| Shares at the same paths, and hybrid folders | Copying hybrid folders back to the Mac |
| Linux machines, `ssh` into them, their commands on the host, and snapshots and copies of them | Snapshots in a moment on a Mac ([ADR 0037](adr/0037-a-snapshot-is-a-clone-of-the-machine-s-files.md)) |
| Kubernetes on the same Docker, from the command line and in the app, with its services on this computer's ports and by name ([ADR 0038](adr/0038-kubernetes-is-k3s-on-our-docker.md)) | Pausing a cluster that has nothing to do |
| The Docker of a server, in the app, over the user's own `ssh` ([ADR 0039](adr/0039-remote-engines-through-the-user-s-ssh.md)) | The user's other computers ([ADR 0045](adr/0045-the-user-s-other-computers.md)) |
| Windows of Linux programs on a Linux desktop, and on a Mac once Settings has them on; `/dev/kvm` in machines on Linux and Windows | The same windows on Windows, `/dev/kvm` on Macs with an M3 or newer |
| Serial ports of the Mac in containers and machines, off until asked for. No other USB devices ([ADR 0046](adr/0046-usb-devices-by-the-system-s-own-way.md)) | |
| hideOS as a computer in a window, on Intel Macs ([ADR 0042](adr/0042-hideos-is-a-machine-light-or-whole.md)) | hideOS as a light machine |
| Names under `localhost`, and HTTPS with a certificate of the user's | HTTPS with a CA of hideCore's own; container IPs, and the privileged helper they need |
| What each container and machine costs | |
| Images for the other architecture through QEMU; Rosetta is written, to be checked on Apple silicon | |
| Signed releases, packages for Linux, and updates from the app | A check of the daemon's own of the guest image before it boots |

What is built was tried on an Intel Mac, for Linux in virtual machines, and for Windows on one computer
with Windows 11. Releases run on
Apple silicon too, where it is not measured yet. Below, a section or an item that is still a
design says so.

## What hideCore is

A fast, light, native app that runs Docker containers and Linux machines on
macOS, Linux and Windows, from the command line or a native window. Free and
open source. The bar is the best engine on each platform, in speed, memory
and polish.

## Core principles

- **Reuse the engine, own the experience.** Containers run on the real Docker
  Engine (Moby, on containerd). hideCore owns what makes the difference: the
  VM, its boot time and memory, file sharing, networking and the interface
  ([ADR 0003](adr/0003-moby-in-the-guest.md)).
- **Native on each platform.** Virtualization.framework on macOS, the native
  kernel on Linux, WSL2 on Windows. No QEMU, no Electron, no web views.
- **Nothing runs that nobody uses.** An idle hideCore costs no CPU. Everything
  is event-driven; nothing polls.
- **Measured, not claimed.** Every performance claim comes from the
  [benchmark suite](BENCHMARKS.md), with its method and raw results published.
- **Plays well with others.** hideCore runs next to another Docker engine without
  breaking it ([ADR 0007](adr/0007-coexist-with-other-engines.md)), and takes over the
  user's `docker` commands once ([ADR 0030](adr/0030-docker-commands-go-to-hidecore.md)).
- **Local and private.** No account, no cloud service, no telemetry.

## Designed for what comes next

Some goals in the [roadmap](ROADMAP.md) shape the architecture today, even
though they are implemented later:

- **Linux machines** (an Ubuntu or Arch shell next to Docker): the guest runs
  *environments*, isolated system containers that share one kernel, and Docker
  is just the first of them ([ADR 0005](adr/0005-one-vm-many-environments.md)).
  The core's model speaks of environments, never of "the dockerd".
- **Three platforms:** everything platform-specific sits behind one backend
  interface in `hidecore-platform`. The daemon, CLI and UI do not know whether
  the engine runs in a VM, in WSL2 or on the host kernel.
- **A desktop app:** the daemon is the single owner of state and publishes
  events. The CLI and the UI are clients of the same API, so the UI adds no
  logic of its own.

## Components

```mermaid
graph TD
    cli["hidecore-cli<br/><i>hidecore</i>"]
    ui["hidecore-ui<br/><i>hideCore.app</i><br/>window, menu bar"]
    daemon["hidecore-daemon<br/><i>hidecored</i><br/>per-user, owns all state"]
    core["hidecore-core<br/>model, config, protocols"]
    platform["hidecore-platform<br/>macOS / Linux / Windows backends"]
    guest["hidecore-guest<br/><i>agent inside the VM</i>"]
    docker(["docker CLI, Compose,<br/>IDEs, Testcontainers"])
    moby(["dockerd + containerd"])

    client["hidecore-client<br/>control and Docker APIs, live state"]
    cli --> client
    ui --> client
    client -->|control socket| daemon
    client -->|docker.sock, docker-watch.sock| daemon
    docker -->|docker.sock| daemon
    daemon --> core
    daemon --> platform
    platform -->|vsock| guest
    guest --> moby
    client --> core
```

| Crate | Responsibility | May depend on |
|---|---|---|
| `hidecore-core` | The model (environments, containers as hideCore sees them, projects, ports, mounts), configuration (`config.toml`), and the wire types of both protocols: client↔daemon and host↔guest. | `serde`, `toml`. No I/O beyond reading files, no platform code. |
| `hidecore-platform` | One backend per platform behind a common interface: start, stop, pause and resume the engine host; open streams to it; share folders; report resources. The macOS backend drives Virtualization.framework. Also the one place for the sockets or pipes that programs on one computer meet at (`ipc`), and for who may open a file (`files`). | `tokio`, `sysinfo`; `objc2-virtualization` (macOS), `windows-sys` (Windows). Allowed `unsafe` only in `src/macos/` and `src/windows/`. |
| `hidecore-wsl` | hideCore's own WSL distribution, from Windows' side: imports it, gives it each new base system and holds the box in it, all through `wsl.exe` ([ADR 0033](adr/0033-on-windows-the-box-runs-in-a-wsl-distribution.md)). Its tests have a pretended `wsl.exe` and run on each system. | `hidecore-core`. |
| `hidecore-stream` | How one connection crosses between host and guest, the same code at both ends, with flow control of its own ([ADR 0019](adr/0019-every-stream-has-its-own-flow-control.md)). | `tokio`. |
| `hidecore-usb` | A made-up USB serial adapter, for the guest's own driver of such adapters ([ADR 0046](adr/0046-usb-devices-by-the-system-s-own-way.md)). The daemon puts a serial port of the Mac behind it, or a made-up one for trials. | `tokio`. |
| `hidecore-desktop` | What the guest's compositor and the Mac's program that shows its windows say to each other, and the pieces of pictures between them ([ADR 0040](adr/0040-linux-programs-have-windows-of-the-computer-s.md), 5). On Linux also how the agent hands the compositor its sockets. | `lz4_flex`, `rustix`, `serde`. |
| `hidecore-compositor` | Has the windows of Linux programs in the guest, and sends the Mac what is new of their pictures ([ADR 0040](adr/0040-linux-programs-have-windows-of-the-computer-s.md), 5). Linux only. The agent starts it. | `smithay`, `rustix`, `hidecore-desktop`. |
| `hidecore-screen` | Shows the windows of Linux programs as the Mac's own, in a process of its own. The daemon starts it, once Settings has windows on. | `hidecore-desktop`, `hidecore-platform`. |
| `hidecore-session` | Both ends of a program that runs somewhere else, with its terminal: a shell in a machine, and a command of the Mac's that a machine asked for. | `hidecore-core`, `rustix`, `signal-hook`. |
| `hidecore-grpc` | One gRPC call over a connection that is already open: the client's to BuildKit, the agent's to containerd. | `h2`, `prost`, `tokio`. |
| `hidecore-appimage` | What an AppImage of hideCore begins with: copies hideCore into the user's folder and starts it there ([ADR 0029](adr/0029-linux-packages-carry-one-folder.md)). | `hidecore-core`, `backhand`. |
| `hidecore-licenses` | Runs when packages are built, and is in none: lists what is in one, with its licenses and sources ([ADR 0025](adr/0025-licenses-are-read-from-what-is-packaged.md)). | `hidecore-core`, `spdx`, `zip`. |
| `hidecore-daemon` | `hidecored`: the per-user daemon. Lifecycle, the Docker socket proxy, port forwarding, file events, idle freezing, memory reclamation, the control API. | `hidecore-client` (Docker's configuration), `hidecore-core`, `hidecore-platform`, `hidecore-session`, `hidecore-stream`, `hidecore-usb`, `tokio`. |
| `hidecore-computer` | On a Mac, the program that is one whole computer with its window ([ADR 0042](adr/0042-hideos-is-a-machine-light-or-whole.md)), in an app of its own inside hideCore's. The daemon starts it and speaks to it over a socket, and it goes on without the daemon. | `hidecore-core`, `hidecore-platform`, `tokio`. |
| `hidecore-guest` | The agent inside the VM, built for Linux (musl, static): the guest's init ([ADR 0011](adr/0011-the-guest-system-image.md)). Brings the guest up, runs the environments, watches Docker events, answers the daemon, reads the files of volumes, images, containers and machines ([ADR 0020](adr/0020-the-agent-reads-volumes-and-images.md)). That last part is a library, tested on Linux without a VM. | `hidecore-core`, `hidecore-grpc`, `hidecore-session`, `hidecore-stream`, `bollard`, `rustix`, `tokio`, `tokio-vsock`. Allowed `unsafe` only in `src/sys.rs`, to enter namespaces. |
| `hidecore-peers` | The connection between two of the user's computers, and how they are paired ([ADR 0045](adr/0045-the-user-s-other-computers.md)): TLS 1.3 with both keys, the six digits, who may ask and who is let in. Nothing uses it yet. | `rustls`, `ring`, `tokio`; `hidecore-platform`. |
| `hidecore-keeper` | Where the key of this computer is kept: the login keychain, the security chip or Windows' data protection, `systemd-creds`, the keyring or a file ([ADR 0045](adr/0045-the-user-s-other-computers.md), 7). Nothing uses it yet. | `hidecore-peers`, `hidecore-platform`, `ring`; `oo7` on Linux, `windows-registry` on Windows. |
| `hidecore-client` | What clients share: the control API, changes to `config.toml` that keep the user's comments, a small Docker API client, the copy from another engine ([ADR 0016](adr/0016-migrating-between-docker-engines.md)), the live picture of what runs ([ADR 0018](adr/0018-the-app-looks-without-touching.md)), and the way to a Docker on another computer ([ADR 0039](adr/0039-remote-engines-through-the-user-s-ssh.md)). Blocking, on threads of its own; no GPUI. | `hidecore-core`, `hidecore-platform`, `serde_json`, `toml_edit`; `hidecore-grpc`, `prost` and `tokio` to speak to BuildKit. |
| `hidecore-cli` | `hidecore`: a thin client of the control API; on macOS it also registers the daemon's launch agent. | `hidecore-client`, `hidecore-core`, `hidecore-session`, `hidecore-platform` (macOS), `clap`. |
| `hidecore-update` | Finds a newer release on GitHub, checks it and puts the whole app in the place of this one ([ADR 0022](adr/0022-the-app-replaces-itself-whole.md)). What differs by system is behind one interface: a Mac's app and an AppImage replace themselves, on Windows the installer does it, a package tells of the new version. | `hidecore-client`, `hidecore-core` (macOS); `ureq`, `sha2`, `rustix`. |
| `hidecore-ui` | The desktop app and the menu-bar or tray item, on GPUI ([ADR 0002](adr/0002-gpui-and-the-hideterm-identity.md)). | `hidecore-client`, `hidecore-core`, `hidecore-platform` (the machine's facts), `hidecore-update`, `gpui`; `tray-icon` (macOS, Windows), `tauri-winrt-notification` (Windows), `ksni`, `notify-rust` and `zbus` (Linux). |
| `hidecore-bench` | The benchmark runner: drives hideCore and the other engines through the same scenarios and records the results. | `hidecore-core`. |

Do not create crates before there is code for them. Split one out when the
boundary is already clear inside an existing crate. The guest image is not a
crate: it lives in `guest/` (see [The guest](#the-guest)).

## The daemon

`hidecored` runs as the logged-in user, never as root
([ADR 0006](adr/0006-per-user-daemon-and-helper.md)). On macOS it is the app's
launch agent, registered through `SMAppService`, so macOS asks for
permissions in hideCore's name ([ADR 0013](adr/0013-the-daemon-is-the-app-s-launch-agent.md));
`hidecore start` registers it and `hidecore stop` unregisters it. An app built
here has no signature that lasts, and so no agent: its `hidecore start` runs
the daemon itself. Opening the app runs its `hidecore start` when no daemon
answers, and otherwise finishes what an earlier start left undone (ADR 0030).
The window opens where it was, with the section, the widths and the sidebar it had:
`app.json` in `~/.hidecore` has them. If its display is gone, it comes wholly onto the
main one. In these habits, its menus and its buttons the app is as hideTerm and hideGit
are.

Every page of the app that lists something is one `List` (`list.rs`), and a `Kind` says what is
its own: `networks.rs` is the shortest that has all of it.

- **What can be done to an item** is one list, `Kind::verbs`. Its buttons, its menu, the keys and the
  line for several chosen items take it from there. `Kind::extras` adds to the menu: something to
  ask Docker, a tab of the item's pane, a form about the item (`AnyForm`), another section.
- **What the page makes** is `Kind::MAKES` and `Kind::Form` (`form.rs`): the **+**, and the button of
  an empty page.
- **What the page can do besides**, to none of its items, is `Kind::of_page`: buttons under the table,
  and its own menu beside the rows.
- **Work that takes time** is a `Job` (`work.rs`), which runs in `hidecore_client::work`: its progress,
  its output, stopping it, and why it failed.
- **What nothing uses** is `Kind::UNUSED` (`unused.rs`), found and deleted by
  `hidecore_client::unused`. It deletes what it showed, and not what Docker's `prune` would choose.

Closing its window leaves the app in the menu bar, or in the tray of Windows and of a Linux
desktop that has one, unless the user turned that off; quitting the app leaves
the daemon running. On Linux and Windows the window is then closed for good, since Wayland
and GPUI on Windows hide none, and what it showed waits for the next one (`menu_bar/away.rs`). There
a user has one app: opened again, it shows the window of the one that runs, which it finds by a name
on the session's D-Bus or by a pipe (`instance.rs`).

The icon there tells what goes on: the engine starts, sleeps or works, a container came up
or failed. One place decides what is told (`menu_bar/watch.rs`), and one draws it and has
it move (`menu_bar/icon.rs`), for all systems. macOS gets pixels and takes their shape. A
Linux panel gets every frame as an SVG file, which it draws in its own color. For Windows it is
drawn in the taskbar's color and size, again whenever these change. Nothing runs
while the icon rests, and who asked the system for less motion sees it only lit or faint.

What the user should hear of while they look at something else comes as the system's own
notifications, from the app ([ADR 0049](adr/0049-notifications.md)). `notifications.rs` finds what is news in the live
picture, `hidecore_client::falls` reads from Docker's events which container fell by itself, and
`notifications/system.rs` has each system's way to show one and to hear of its click.

It owns everything with state: the VM, the forwarded ports, the shares, the
environments. Clients never talk to the guest directly.

### Paths

| What | Where | Why |
|---|---|---|
| Configuration | `~/.config/hidecore/config.toml` | Lives in dotfiles, as hideTerm's does. |
| Data (disks, images, logs) | `~/.hidecore/` | Short on purpose: Unix socket paths are limited to 104 bytes on macOS. |
| Control socket | `~/.hidecore/run/hidecore.sock` | Mode `0600`, in a directory only the user can enter. |
| Docker socket | `~/.hidecore/run/docker.sock` | Reached through the `hidecore` Docker context. |
| Docker socket for watching | `~/.hidecore/run/docker-watch.sock` | The app's: never wakes the VM, and does not count as use ([ADR 0018](adr/0018-the-app-looks-without-touching.md)). |
| Whole computers on a Mac | `~/.hidecore/computers/NAME/` | Its disk, its firmware's memory and what was chosen for it; its installer too, until that has done its work. Its program is reached at `run/computer-NAME.sock`. |
| Sockets that lead to other computers | `~/.hidecore/run/remote/`; on Linux `$XDG_RUNTIME_DIR/hidecore-remote/` | Each in a folder of its connection's, there only as long as that. On Linux not in the home folder, where a container could reach them. On Windows the engine's is a pipe, and the folder has only settings ([ADR 0039](adr/0039-remote-engines-through-the-user-s-ssh.md)). |
| The three sockets on Windows | Named pipes: `\\.\pipe\hidecore-<user>`, `hidecore-docker-<user>` and `hidecore-watch-<user>` | The user's alone. The app has a fourth, `hidecore-app-<user>`, by which the next one finds it. |
| Images, volumes and machines on Windows | `%LOCALAPPDATA%\hideCore\wsl` | The disk of the WSL distribution, which is not to follow the user to another computer. |

### Control API

Length-prefixed JSON frames over the control socket, the same shape as
hideTerm's session protocol: a `hello` with a version check, then requests and
replies. The requests are `status`, which also says what the VM's process
costs the Mac and the `config.toml` the daemon started with, `start` and `stop`; `quit`, which ends a
daemon that launchd does not run; `watch`, which sends
the status again on every change; `files`, which turns the connection into
one to the guest's agent, to read a volume, an image, a container or a machine
([ADR 0020](adr/0020-the-agent-reads-volumes-and-images.md)); and those of
Linux machines: list, make, start, stop, delete, `session`, which turns the
connection into a program's input and output, and `ssh`, which turns it into one to an
SSH server in a machine. Containers, logs and stats come from the
Docker API itself, on a second socket, `docker-watch.sock`, whose connections
neither start the VM nor keep it from stopping, so an app left open does not
either.

### The Docker socket proxy

`docker.sock`, on Windows a pipe, belongs to the daemon, not to the guest. Each connection:

1. **Wakes the VM** when it is paused or stopped.
2. **Counts as activity**, which decides when the VM may freeze.

Of what passes through, the daemon reads the heads of the requests, and one body: that of a
container to be made. If it is to have a folder of this computer that is not shared, Docker
would make an empty one in its place inside of the engine, so the daemon refuses it, and says
which folder and where to share it (`api.rs`, `unshared.rs`). Where anything about that cannot be
told, Docker is asked as if this were not there. All else goes through piece by piece, and
hijacked connections (`attach`, `exec`) and HTTP upgrades are their two sides' own from then on.
The daemon never implements Docker API endpoints of its own.

On Windows it also translates the paths in requests and answers ([below](#windows-host)).

It costs 0.06 ms a request and 0.7 s of one processor for each GB of `docker save` or `docker load`,
with the same time on the clock (measured on Linux, against the same engine without it).

## The VM (macOS)

The macOS backend uses Virtualization.framework directly, through
`objc2-virtualization` ([ADR 0004](adr/0004-virtualization-framework-directly.md)).

- **One VM** per user, Linux, booted straight from our kernel and initramfs
  (`VZLinuxBootLoader`): no firmware, no bootloader.
- **Disks:** a read-only base image (the guest system, replaced whole on
  update), a sparse data disk (images, volumes) that persists, and one like it for Linux machines
  ([ADR 0037](adr/0037-a-snapshot-is-a-clone-of-the-machine-s-files.md)). That is XFS, on which two files can have
  the same blocks, and is formatted when the first machine is made. `machine/disk.rs` knows which disk a machine is
  on: one from before is on the data disk until something wants to clone it. If the machines' disk does not mount,
  nothing repairs it by itself: Docker starts, and the app and `hidecore status` say what is missing and why.
  Freeing space inside the guest shrinks the file on the Mac: both are
  mounted with `discard`, and Virtualization.framework passes it through. Once
  a day the agent trims all of them, for what a power off kept the file system from saying.
- **A full disk:** what a container prints is kept in three files of 100 MB at most, unless it has options of its
  own. While the engine runs, the daemon looks at the room on the computer's disk, the sooner again the less there
  is, and says so below 3 GB, in the app and in `hidecore status`: a disk of the engine that cannot grow fails in
  the middle of a write, and Windows takes it away from WSL. On a Mac it freezes the VM below 512 MB, and has it
  go on by itself from 1 GB: Linux would get an error for what a program had written long before. On Windows it
  freezes the box, below 1.5 GB, until there are 2. That stops programs, and not what WSL's Linux still has to write
  for them, so the launcher has the kernel keep no more than 1 GB of that for hideCore's disk. Clients hear
  why meanwhile, and the user can still stop the engine. On Linux a program hears of a full disk itself.
- **Certificates:** what was added to the computer the engine trusts too. The daemon reads it at
  each start of the engine (`trust.rs`) and tells the agent, and Docker's environment waits for
  that before `dockerd` begins
  ([ADR 0032](adr/0032-the-engine-trusts-what-the-user-added.md)). On Linux and Windows it is the same.
- **Architectures:** the guest matches the host (arm64 on Apple silicon,
  x86_64 on Intel). Images for the other architecture run through
  `binfmt_misc` ([ADR 0014](adr/0014-other-architectures-through-binfmt-misc.md)):
  amd64 through Rosetta (`VZLinuxRosettaDirectoryShare`) where the Mac has it,
  otherwise through the static QEMU user emulator the base image carries.
- **Threading:** Virtualization.framework objects must be used on the dispatch
  queue that created them. The backend owns one serial queue and talks to the
  async world only through channels; no `VZ*` object crosses it.
- **Entitlement:** the binary that creates the VM needs
  `com.apple.security.virtualization`, so even development builds are signed
  (ad hoc locally, with Developer ID for releases).
- **Supported systems:** macOS 13 or later on Apple silicon and Intel
  ([ADR 0009](adr/0009-apple-silicon-first.md)). Features that need a newer
  system are detected at runtime and turned off with a clear message.

### Host ↔ guest

All host↔guest traffic goes over virtio sockets (vsock), never over the
network:

- **Control:** connections to the agent (frames as in the control API) for the
  clock, file events and power off. One of them is a feed that says which
  containers run, the ports they publish and the folders they mount, and which
  machines there are.
- **Streams:** every forwarded connection (the Docker socket, a published port,
  a shell in a machine) opens its own vsock connection, starting with a small header
  that names its target. The Docker socket and TCP ports then have flow control
  of their own, so a client that stops reading holds up nobody else
  ([ADR 0019](adr/0019-every-stream-has-its-own-flow-control.md)).

## The guest

`guest/` holds what builds the guest image: the kernel configuration (virtio
fs, vsock, balloon, network, `binfmt_misc`, the cgroup and namespace features
Docker needs), a minimal root filesystem, and the scripts that build both for
arm64 and x86_64 in CI. The guest image relies on the app's code signature,
which covers the whole bundle; the daemon has no check of its own.

`hidecore-guest` is the guest's init (PID 1), so boot does not wait on a
general-purpose init system. It mounts the filesystems, brings up the network,
starts the environments and reports readiness over vsock.

### Environments

Each environment is an isolated system container with its own root filesystem,
namespaces and cgroup ([ADR 0005](adr/0005-one-vm-many-environments.md)):

- **docker** (always present): runs `dockerd` and `containerd`.
- **Linux machines** ([ADR 0023](adr/0023-linux-machines.md)): Ubuntu, Debian,
  Fedora and Arch with systemd, and Alpine with OpenRC, each with a user of the
  Mac user's name and the Mac's files at the same paths. Each is a folder, `/mnt/machines/machines/NAME` in the VM and `/mnt/data/machines/NAME` elsewhere, with the
  distribution's files and a `machine.json`. Three processes of the agent's
  binary run one (`machine/launch.rs`): *outside* has the VM's rights and gives
  the machine its user IDs, cgroup, files and network interface; *inside* is
  root only in the machine's user namespace and builds what it sees; *init*
  becomes its `/sbin/init`. A shell is a unit of the machine's own systemd, so
  it is a login like any other (`machine/session.rs`); without systemd the agent becomes
  the user itself, with the groups that the machine's files give it.
  `ssh` reaches a machine through `hidecore ssh-proxy`, for which the agent starts
  the machine's own `sshd` with that one connection (`machine/ssh.rs`): nothing
  listens. `mac` (or `host-exec`) and `xdg-open` in a machine ask the Mac through a socket that only
  that machine has (`machine/asks.rs`); the daemon fetches what was asked and decides
  (`commands.rs`).
  What a container image lacks to be a system is installed by the scripts in
  `machine/setup/`. `machine/look.rs` finds out what the Mac has to know: the
  ports a machine listens on, and which of the Mac's folders it watches.
  A snapshot is a folder in `NAME/snapshots` with the machine's files again, cloned where the disk
  can (`machine/jobs.rs`, ADR 0037). Every copy is made in a folder with a dot before its name and
  takes its place in one step (`snapshots.rs`), so that an agent that ends half way leaves all of it whole.

Environments share the kernel, the memory and the disks, so a new one costs
seconds and megabytes, not a new VM.

## Files

- **Shares:** on macOS, `/Users`, `/Volumes`, `/private`, `/tmp` and
  `/var/folders` (configurable) are shared over VirtioFS and appear at the
  **same paths** in every environment, so `-v $PWD:/app` works with no
  translation, from another disk, through a symlink, or from a temporary
  folder a tool made. The guest system mounts them under `/mnt/host`, since
  the Mac's `/tmp` is not its own; environments bind them at the Mac's
  paths. Other paths are shared only when the user adds them.
  Every user in a container finds these files its own, and what it creates
  belongs to the user on the Mac, who is also the one whose permissions count
  ([ADR 0024](adr/0024-on-a-share-the-owner-is-whoever-asks.md)).
- **File events:** VirtioFS does not tell the guest about changes made on the
  Mac, so file watchers (Vite, Next.js, nodemon, cargo-watch) would never fire.
  The daemon watches the folders that running containers mount and sends the
  changes to the agent, which sets each file's mode to the one it has: the
  guest's kernel then raises the event
  ([ADR 0015](adr/0015-file-events-reach-containers.md)).
- **Hybrid folders** (opt-in, per project and folder): generated folders
  (`node_modules`, `target`, `.venv`) stay on the VM's disk instead of the
  share, at native speed. dockerd's default runtime in the guest adds the
  mounts as containers are created, then hands over to `runc`
  ([ADR 0017](adr/0017-hybrid-folders-through-an-oci-runtime.md)). Trade-off:
  the Mac no longer sees those folders, which matters to editors that read
  `node_modules`; a lazy copy back to the Mac is on the roadmap.

## Networking

- **Outbound:** Virtualization.framework's NAT attachment in M2. Known weakness:
  some corporate VPNs break it. A userspace network stack behind a file-handle
  attachment is the planned answer, decided in an ADR when it is measured.
- **Published ports:** the agent watches Docker events; for every published
  port the daemon listens on the same port on `127.0.0.1` (and `::1`) and
  carries each connection over vsock. UDP ports get one vsock stream per
  client address on the Mac, carrying its datagrams both ways, closed after
  two quiet minutes. Nothing listens on other interfaces unless the
  container asked for it.
- **Linux machines** are on a bridge of their own in the VM, `hidecore0`, on a
  network that nothing else there uses, behind the VM's address. They reach each
  other and the ports that containers publish.
- **Domains**: `<project>.hidecore.localhost`,
  `<service>.<project>.hidecore.localhost` and
  `<container>.hidecore.localhost` always are the loopback, so there is no DNS
  server and nothing privileged. The daemon listens on port 80 there and leads
  each connection to its container by the name in its first request
  ([ADR 0021](adr/0021-local-domains-are-names-under-localhost.md)). With a
  certificate of the user's the names answer over HTTPS too, on 443, through a proxy in the
  daemon that reads HTTP
  ([ADR 0027](adr/0027-local-https-is-asked-for-and-limited-to-our-names.md)).
- **Container IPs** (a design): containers reachable by IP from the Mac. This needs a
  route, which only the privileged helper may install
  ([ADR 0006](adr/0006-per-user-daemon-and-helper.md)).

## Resources

- **Idle:** when nothing has used hideCore for `idle.after` (five minutes: no
  connection to the Docker socket or a forwarded port opened or closed, no
  container started or stopped), the daemon acts on what the guest's feed
  says runs. With no container, it powers the VM off. With containers, and
  `idle.freeze = "no-traffic"`, it pauses the VM: zero CPU, memory kept. The
  next connection to the Docker socket or a forwarded port, or `hidecore
  start`, boots or resumes it before the connection goes through; a resume
  takes about a millisecond, and the daemon then sets the guest's clock.
  What ran when the daemon ended, as at a logout, has it boot the VM by itself
  when it is back (`returns.rs`).
  A Linux machine that nobody uses goes to sleep first, after the same time
  (`machines.rs`, ADR 0023, 8).
- **Memory:** the VM gets a ceiling, not a reservation, and gives its memory
  back by stopping ([ADR 0010](adr/0010-memory-comes-back-by-stopping.md)):
  with nothing running, an idle VM powers off and boots again on the next
  connection; with containers running, it is meant to save its state and stop
  where the Mac can (Apple silicon, measured on the M5 in M4), and only
  pauses where it cannot (Intel). The
  balloon returns nothing to macOS on Intel; on Apple silicon it is measured
  before it is relied on.
- **Per-container cost** ([ADR 0026](adr/0026-memory-is-shown-by-who-holds-it.md)): the agent attributes guest memory and CPU to
  containers and environments, so hideCore can say what each one costs the Mac,
  not what its cgroup reports.

## Linux host

The kernel is already Linux, so there is no VM. A box of the user's own
namespaces takes its place ([ADR 0028](adr/0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md)):
the guest's base image and agent run in it without root, with a Docker of
hideCore's own beside any other, and the daemon reaches the agent on Unix
sockets. Linux machines run in the same box.

## Windows host

WSL has the VM, one for all of the user's distributions. hideCore's box runs in it, in a distribution
of its own, and the daemon, the app and the command line are Windows programs
([ADR 0033](adr/0033-on-windows-the-box-runs-in-a-wsl-distribution.md)).

- **The distribution,** `hidecore`, is imported at the first start (`hidecore-wsl`), and never again: its disk
  has the images, volumes and machines. It holds little more than the launcher. The base system lies packed
  beside the daemon, and is unpacked into the distribution when it is another one, as after an update.
- **The launcher** (`wsl.rs` in `hidecore-guest`) runs for as long as the daemon holds the `wsl.exe` that
  started it. As root it makes the box's cgroup and mounts the shared folders; the box, and from then on the
  launcher too, are an ordinary user's. Over its input and output they speak in lines of JSON
  (`hidecore_core::wsl`): start, freeze, go on, and what the box costs. When its input ends, so does the box,
  and a daemon that crashed leaves none behind.
- **To the agent** the daemon connects over vsock (`AF_HYPERV` on Windows' side). The launcher listens on two free
  ports, says which, and passes each connection on to the agent's Unix sockets. The box itself can make no
  socket of vsock ([SECURITY.md](SECURITY.md#on-windows)).
- **Pipes** take the place of the sockets, in message mode: an empty message says that one way has ended, as
  Docker's own tools have it.
- **Paths:** `C:\src` is `/mnt/c/src` in the box. The daemon translates them in the requests that make containers and
  volumes, and back in the answers.
- **Folders** come over WSL's own file server, 9p, with its way of caching: what is read is right without any
  event. Their files all belong to root in the box.
- **File events** go the way they go on a Mac. Over 9p an event is only heard below the mounted folder while that folder
  is held open, so the agent holds those that containers mount (`hold.rs`), up to 10,000. A folder that a container
  makes itself, and in machines all but the top of a watched folder, are not heard.
- **Ports** are the daemon's to open, as on a Mac. The box has a network of its own, so WSL's forwarding sees
  nothing of them. No other program can share one.
- **Machines** are those of Linux. Commands that they run on the computer are Windows programs, with a
  console of their own where the caller has a terminal.
- **At login** Windows opens the app, which starts the daemon and stays in the tray
  ([ADR 0035](adr/0035-hidecore-starts-at-login-unless-told-not-to.md)). Nothing starts a daemon again that crashed, until
  the app or `hidecore start` does.
- **The installer** (`assets/windows/hidecore.iss`, Inno Setup) is for the current user and asks for no administrator. It
  updates too: the app downloads the new one, checks it and starts it
  ([ADR 0022](adr/0022-the-app-replaces-itself-whole.md), 12 to 15). Removing hideCore keeps its data.

What the daemon and the control protocol need of the system is in few places, so that the
rest is the same code everywhere:

| What | Where | On Windows |
|---|---|---|
| Sockets and pipes, between hideCore's programs, Docker's and the engine | `hidecore_platform::ipc` | Named pipes, the user's alone, in message mode |
| Who may open a file, and what a file is like | `hidecore_platform::files` | The rights of the user's own folder, and for keys the user alone; Windows' attributes and times |
| The sockets' names, and how Docker writes them | `hidecore_core::paths` | `\\.\pipe\hidecore-docker-ana`, `npipe:////./pipe/hidecore-docker-ana` |
| Paths in Docker's requests and answers | `hidecore_core::drives`; `hidecore-daemon`, `api.rs` | Translated |
| Signals, the log, holding a port, the browser, the shared folders' paths, a machine's commands | `hidecore-daemon`, `os.rs` | `os/windows.rs` and what is beside it |
| Where the engine runs | `hidecore-daemon`, `macos.rs`, `linux.rs`, `windows.rs` | `hidecore-wsl`, and `hidecore_platform::windows::vsock` |
| What starts at login | `hidecore_core::autostart`; `hidecore-daemon`, `login.rs` | A value in the user's `Run` key |

Two things of `hidecore-client` are for macOS and Linux only: how much space is free, before Docker's data is
moved from another engine, and links in what is copied out of a volume.

## Security

What each part can reach, what was tried and what is proposed is in
[SECURITY.md](SECURITY.md).

- No unauthenticated Docker API on TCP, ever. Sockets and pipes are reachable by
  the user only.
- The daemon runs unprivileged. There is no privileged helper: the first one brought a
  Mac down and was withdrawn
  ([ADR 0034](adr/0034-docker-s-usual-socket-leads-to-hidecore-when-asked.md)).
- The guest sees only the paths the user shared.
- Releases are signed on macOS, notarized, and published with their checksums, which the
  app checks before it replaces itself
  ([ADR 0022](adr/0022-the-app-replaces-itself-whole.md)). The app's signature covers the
  guest image in its bundle. The installer for Windows has no signature yet.
- Linux machines and containers share the guest kernel: they are isolated from
  each other like containers, not like VMs. A machine's root is nobody in the VM,
  and gets no disk, no kernel settings and no way to the agent: the kernel is
  built without vsock's loopback, which would be one. Untrusted workloads need a
  separate VM (microVM isolation is in the backlog).

## Testing

- `hidecore-core`: unit tests, no I/O.
- `hidecore-daemon`: tests against a fake machine. `hidecore-guest`: unit
  tests, on Linux. The Guest workflow also boots the real guest in QEMU and waits
  for Docker to answer. With Virtualization.framework it is run by hand, on
  the development Macs: hosted macOS runners cannot run it.
- **Acceptance:** the owner's real projects must work unchanged. That suite
  decides when a release is ready for daily use.
- `hidecore-ui`: as little logic as possible; whatever can be tested without a
  window belongs in another crate.

## References

Projects worth studying. Check licenses before copying any code.

- [Moby](https://github.com/moby/moby) (Apache-2.0) and
  [containerd](https://github.com/containerd/containerd) (Apache-2.0): the
  engine we ship.
- [Lima](https://github.com/lima-vm/lima) and
  [Colima](https://github.com/abiosoft/colima) (Apache-2.0 / MIT): VMs for
  containers on macOS, including Virtualization.framework.
- [vfkit](https://github.com/crc-org/vfkit) (Apache-2.0): a small, readable
  Virtualization.framework driver.
- [gvisor-tap-vsock](https://github.com/containers/gvisor-tap-vsock)
  (Apache-2.0): a userspace network stack over vsock.
- [Incus](https://github.com/lxc/incus) (Apache-2.0): system containers, and the
  distribution images they use.
- OrbStack: proprietary. Its behavior and documentation are fair to study; its
  code, assets and interface are not to be copied.
