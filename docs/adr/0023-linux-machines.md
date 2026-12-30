# 0023. Linux machines: whole distributions in system containers

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

M6 brings Linux machines: an Ubuntu or a Fedora next to Docker, with its own
packages, services and shell, that knows the user and sees the Mac's files.
[ADR 0005](0005-one-vm-many-environments.md) made room for them as more
environments in the one VM, and left open whether our own code or an existing
tool runs them, to be decided by measurement.

A machine is not a bigger container. It has an init system, lives for months,
and people treat it as a computer: they `sudo`, install services, restart it.
The docker environment ([ADR 0011](0011-the-guest-system-image.md))
is root in the VM, which is fine for a program we ship and not for a system
the user changes at will.

### What was tried

The guest's own kernel (6.18.70, x86_64, as CI built it) and base image were
booted in QEMU, and five distributions run on them as described below, by less than a
hundred lines of test code that are not part of hideCore. QEMU emulated the processor,
so only sizes and yes-or-no answers count, not times.

| | Init | On disk | Reaches | Memory: the machine's cgroup | Memory the VM lost |
|---|---|---|---|---|---|
| Ubuntu 26.04 | systemd 259 | 207 MB | `running` | 17 MB | 13 MB |
| Debian stable | systemd | 217 MB | `running` | 18 MB | 16 MB |
| Fedora 45 | systemd 262 | 235 MB | `running` | 21 MB | 9 MB |
| Arch | systemd 262 | 471 MB | `running` | 31 MB | not read |
| Alpine | OpenRC | 30 MB | its runlevel, with no service in it | 1 MB | none to see |

"Running" is with the units masked that the Decision names. The memory is of a
machine that has just started and does nothing; about half is file cache. The
last column is how much `MemAvailable` fell, once each, so read it as a size
and not to the megabyte. A login session with a user manager adds about 12 MB.
Idle, the Ubuntu one used 0.1% of one emulated processor.

Also seen to work in the Ubuntu machine: `sudo`, user units and their journal,
SSH and SFTP without a port, `iptables`, an own `ip_forward`, `dockerd` as a
service with overlayfs and a published port, `reboot` and `poweroff` told apart
from outside, and a clean stop in 0.8 s.

Not tried: Apple's file sharing, arm64, real services under OpenRC, the bridge
next to Docker's own, and anything on a Mac.

## Decision

### 1. What a machine is

- **A system container of its own user namespace.** It gets every namespace the
  docker environment has, and a user and a network one besides. Its root is
  nobody in the VM: each machine has a range of 1,048,576 user IDs, so
  `sudo`, services and containers inside it are other users than in the VM, in
  Docker and in the other machines. The range is that large because rootless
  containers inside a machine need IDs of their own.
- **Its files are a plain folder on the data disk**, with the IDs the
  distribution gave them, mounted through an ID map. Nothing is rewritten when
  a machine is made, moved or exported.
- **Our own launcher runs it**, the one of ADR 0011 with these additions. The
  machine's own `/sbin/init` is its PID 1; nothing of ours runs inside.

| Shared with the VM | Its own |
|---|---|
| The kernel, the processors, the memory and its ceiling | Root filesystem, users, packages, services |
| The data disk's free space | Processes, hostname, IPC, cgroups, `/dev`, `/tmp` |
| The Mac's folders that it was given | Network: interfaces, address, ports, firewall |

**What root in it can do.** Everything in the machine. Not in the VM: it could
not mount the data disk, write the kernel's settings or see other processes.

**What it can do to the Mac's files that it was given** is what the user could
do, and not only root: every process in the machine can, whatever its user. A
service that runs as `nobody` reads a 0600 key in the user's home. On a share,
file modes separate nobody. The app says so where the folders are set.

**What this is not.** A machine is no place for hostile code. A hole in the
kernel leads to the VM, and with it to Docker's data and every folder shared
with the VM. No hole at all is needed for the user's home: who can write to
`~/.zshrc` runs on the Mac when the next terminal opens. That is why which
folders machines see can be set, for all and for each one (4), and why the app
says this where it is set.

*Considered:*

- *Root in the VM, as the docker environment.* Simpler by the ID maps. One
  `mount /dev/vdb` and a machine has everybody's data.
- *LXC, Incus or systemd-nspawn.* They do this well. They also bring a daemon
  and a database, a C library with its own configuration, or systemd in the
  base image, to do for us what those few lines did in the test. Their memory was not
  measured: there was nothing left for them to solve.
- *Layers over a shared image*, as containers have. It saves space from the
  second machine on. It ties the machine to an image store for life, and
  Docker inside could not use overlayfs, which refuses to write on top of
  another overlay.

*To check in the VM:* an escape list run as a test: the data disk, other
machines' files, `/proc/sysrq-trigger`, kernel settings, module loading, BPF.

### 2. Where the images come from

- **The distributions' own container images, from public registries. We host
  nothing.** Every one but Arch is published for both processors.

  | | Source, in this order | arm64 |
  |---|---|---|
  | Ubuntu, Debian, Alpine | Docker Hub's official images; Amazon's mirror of them | yes |
  | Fedora | Fedora's registry; Docker Hub | yes |
  | Arch | Arch's repository on Docker Hub; the one on Quay | another project's archive: see below |

- **Then the distribution's own package manager adds what a container image
  leaves out**: the init system, D-Bus, `sudo`, an SSH server, `iproute2`. It
  runs inside the new machine's namespaces, never in the VM. Here, on a fast
  line and without the image itself, that took 3 s (Alpine) to 19 s (Ubuntu).
- **How they are checked:** a tag is resolved over TLS to a digest, and every
  byte is checked against it. Packages are checked by the package manager, with
  the keys in the image. The digest and the date are kept with the machine.
- **What is kept:** the compressed layers, in containerd's store in the VM,
  under a namespace of our own so that `docker images` does not list them. They
  make the second Ubuntu quick, and go when no machine was made of them for a
  month. The unpacked files belong to the machine alone.
- **Releases** are a short list in hideCore: the supported ones of each
  distribution, the newest long-term one by default. A new release needs a new
  hideCore, or `--image`, which takes any reference of the same distribution.
- **Arch on Apple silicon.** Arch itself is x86_64 only. Arch Linux ARM is
  another project: one tarball of 829 MB, last made in August 2026, over
  plain HTTP, [signed](https://archlinuxarm.org/about/downloads) with the
  [key of its packages](https://archlinuxarm.org/about/package-signing). We
  take it with that key pinned in hideCore, refuse it without a good signature,
  and say in the app whose it is.

*Considered:*

- *The images of linuxcontainers.org.* Ready with an init, for both processors,
  Arch included. They are made for that project's own tools, by it and not by
  the distributions; it has
  [closed them to others](https://discuss.linuxcontainers.org/t/important-notice-for-lxd-users-image-server/18479)
  before, and we did not find its terms for a product like ours.
- *Cloud images.* Whole and signed, and made for virtual machines: hundreds of
  megabytes more, a kernel, cloud-init, and often a disk image to take apart.
- *Images made for WSL.* Root filesystems with systemd, from the distributions,
  but not all of them and not all for arm64, set up for Windows. For M8 they
  are worth another look.
- *Building and hosting our own.* Quickest to start, and then their security
  updates are our job for ever.

*To check in the VM:* that containerd's transfer service can pull and unpack
into another namespace for us; all five on arm64.

### 3. The init system

- **systemd by its [container interface](https://systemd.io/CONTAINER_INTERFACE/):**
  `container=hidecore`, the machine's ID in `container_uuid`, mounts shared, a
  notification socket that says when it is up, and `SIGRTMIN+3` to stop it.
- **cgroup:** version 2 only, with a cgroup namespace. The machine's root owns
  its own cgroup and gets every controller, so `MemoryMax=` in a unit works.
- **`/dev`** is a small tmpfs with `null`, `zero`, `full`, `random`, `urandom`,
  `tty`, `fuse` and `net/tun` from the VM, and a `devpts`, `shm`, `mqueue` and
  console of its own. No disk, no `kmsg`. `/sys` is read-only, by which udev
  and what depends on it stay out by themselves.
- **Masked:** `systemd-modules-load` (our kernel has no modules, and the unit
  fails), `systemd-firstboot` (Arch's image stops at boot, probably to ask its
  questions on a console nobody reads), `console-getty`, `systemd-networkd` and
  its wait, `systemd-resolved`, and the SSH server's own unit: Debian starts it
  as soon as it is installed.
- **Alpine:** busybox's `init` with OpenRC, without the terminals `inittab`
  starts, and with the few boot services a container can run. It is stopped
  with `poweroff` inside.
- **`reboot` inside restarts the machine and `poweroff` turns it off.** The
  kernel ends PID 1 with a different signal for each.
- **The kernel** needed nothing new for all of the above. `ufw` and `firewalld`
  want netfilter matches we leave out (`comment`, `multiport`, `limit`, `LOG`).
  They go in if they cost the boot nothing that can be measured. Snaps need
  loop devices and squashfs, and stay out.

*Considered:* our own init with the services started by us, as in the docker
environment. Then a machine is a container with a shell: `systemctl` and every
tutorial fail.

*To check in the VM:* OpenRC with real services; how long each takes to start,
which the emulated processor could not say.

### 4. The user and the Mac's files

- **The Mac's user name, with UID and GID 1000 inside.** On the Mac's folders
  whoever asks is the owner
  ([ADR 0024](0024-on-a-share-the-owner-is-whoever-asks.md)), so the user's
  files there are the user's in the machine, and the ID map needs no exception
  for the Mac's own 501 and 20.
- **Not 501 inside, as on the Mac.** Linux distributions take numbers below
  1000 for services. Under systemd 259 such a user got no user manager and no
  journal of its own, which breaks `systemctl --user`. The Mac's group 20 would
  read as `dialout` or `games`.
- An image that has a user 1000 already (Ubuntu's) loses it first.
- **Home is `/home/<name>`, in the machine.** The Mac's home is at
  `/Users/<name>`. One home for both would have two systems write the same
  `.bashrc`, `.cargo/bin` and caches, with programs neither can run for the
  other.
- **The shell** is the distribution's: `bash`, which Alpine gets installed.
  `--shell` or `chsh` change it.
- **`sudo` asks for no password.** The user has none: whoever controls the
  Mac's account controls the machine.
- **The Mac's folders are at the same paths.** By default, the user's home and
  `/Volumes`, writable. Not `/tmp`, `/private` and `/var/folders`, which the
  docker environment does have: a machine's `/tmp` is its own.
- **Which folders is a setting,** in Settings and in `config.toml`: the list
  that machines get, each folder writable or read-only, or none at all. What
  stands above is only what the list has at first.
- **A machine can have a list of its own instead,** in the app or with
  `--share PATH[:ro]` and `--no-share`. One without follows the setting, also
  when that changes later: who takes the home away in Settings means the
  machines that are there, too. A change applies when the machine starts next,
  and the app says which ones still run with the old list.
- Either list is changed only from the Mac, never from inside, and can only
  hold what the VM is given.
- `hidecore shell` opens in the Mac's current folder if the machine sees it.
- File events work by [ADR 0015](0015-file-events-reach-containers.md): the
  folders of a machine count as those of a container that runs. A whole home is
  too much to watch, so only folders are followed that a process in the machine
  has a watch on.

**What Apple's file sharing does with owners**, seen on the Intel Mac with macOS
15.7 before any code was written, with containers under `/Users` as callers:

- A file belongs to whoever asks. Linux keeps the answer, so the next caller
  sees the one before as the owner.
- User 1048576 creates, reads and appends as any other does. On the Mac all of
  it belongs to the user. A file nobody may write to there is refused to
  everyone, root included.
- `chmod` and `chown` go by the owner Linux kept, and so fail for the user after
  root has looked. `git init` failed that way in half of the tries.

So the guest's kernel has a small patch
([ADR 0024](0024-on-a-share-the-owner-is-whoever-asks.md)): on our shares the
owner always is whoever asks, and the Mac alone decides what is allowed. The
machine's user, its root and its services each see themselves as the owner. The
shares are `nosuid` and `nodev`, in a machine too: a program on the Mac's
folders cannot lend a machine its owner's powers. ID-mapped mounts of the
share, which need [the server's consent](https://lwn.net/Articles/988657/), are
not needed.

A unit that must stay out of the home needs `ProtectHome=` or
`InaccessiblePaths=`. File modes do not do it.

*To check in the VM:* how the watches of a process can be listed.

### 5. The network

- **An address of its own on a bridge in the VM,** set from outside before the
  init starts: no DHCP client, and nothing in the machine to configure. The
  agent picks a private range that neither the VM's network nor Docker uses,
  keeps it, and hides it behind the VM's address. Machines reach each other,
  and what containers publish.
- **DNS** is the VM's `resolv.conf`, read-only, as in the docker environment.
- **A port a machine listens on is on the Mac's `localhost` at once,** on the
  same number, on the loopback only, through the daemon's forwarder
  ([ADR 0019](0019-every-stream-has-its-own-flow-control.md)). Also one that
  listens on the machine's own `127.0.0.1`: the agent connects from inside its
  network. If the number is taken on the Mac, the first keeps it, and the app
  says so. What the system itself opens (DNS, DHCP, time) is left out. Port 80
  belongs to the names, which pass on what is not for one of them. `--no-ports`
  turns it off.
- **How the agent knows:** it reads the machine's table of listening sockets.
  Nothing can start to listen without using the processor, so it reads the
  table only when the machine's cgroup has, once a second at most.
- **Names:** `ubuntu.hidecore.localhost`, by the rule of
  [ADR 0021](0021-local-domains-are-names-under-localhost.md): port 80, then
  8080, then the only one, or else a page that names them, each at
  `3000.ubuntu.hidecore.localhost`. The order for one name is a project, a
  container, a machine. Creating a machine refuses a name that is taken.

*Considered:* the VM's own network, as the docker environment has. No bridge
and no table to read, but two machines could not both have a web server, and
a `ufw enable` in one would close all of them.

*To check in the VM:* that Docker leaves the bridge's traffic alone. `dockerd`
sets the forwarding policy to drop, and has `--ip-forward-no-drop` against it;
IPv6; a VPN on the Mac.

### 6. Shells and SSH

- **`hidecore shell ubuntu [command…]`** goes through the daemon and the agent,
  as `docker exec` does, and needs no SSH. The agent asks the machine's systemd
  for the session, with PAM, so it is a real one: a user manager,
  `XDG_RUNTIME_DIR`, `loginctl`. On Alpine it runs `login`. It creates nothing:
  an unknown name is an error that says how to make one.
- **SSH without a port.** `hidecore ssh-proxy ubuntu` is a `ProxyCommand`. For
  each connection the agent starts the distribution's `sshd -i` in the machine,
  in a unit of its own, with the connection as its input and output. Nothing
  listens, in the machine or on the Mac.
- **The configuration** is `~/.hidecore/ssh/config`, written by us, with a host
  `ubuntu.hidecore` for each machine. `ssh` reads it through one `Include` line
  at the top of `~/.ssh/config`. That file is the user's: the app and
  `hidecore ssh setup` offer to add the line, and show it.
- **Keys:** an Ed25519 pair of hideCore's own in `~/.hidecore/ssh`, readable by
  the user only, made with the first machine. The public half reaches the
  machine through a folder the agent mounts there, so the user's
  `authorized_keys` stay theirs. The machine's host key is made when the machine
  is, and is in our `known_hosts` from the start: there is no first-time
  question, and a changed key is an error.
- **Editors:** those that run the system's `ssh` need no more than this: a
  shell, `tar`, `curl` and forwarding, which are there.

*Considered:*

- *An SSH server in the agent, for all machines.* No package to install. Then
  SFTP, agent forwarding and every corner that editors use are ours to get
  right.
- *`sshd` on a forwarded port.* Works with every client, and opens a door that
  any program on the Mac can knock on.
- *The user's own public key.* It may need a passphrase or a touch, and there
  may be none.

*To check:* VS Code itself and a JetBrains IDE, which ask for a license to be
accepted; Zed and VSCodium work, on Alpine too ([spike](../spikes/m6-editors.md)). Whether
a session from `sshd -i` ends when the window is closed.

### 7. Mac commands from inside

- **What it opens:** a program in the machine that can run commands on the Mac
  is a program on the Mac. No list of allowed commands changes that for one
  that takes arguments.
- **So it is off.** It is turned on for one machine, from the Mac, in the app or
  with `hidecore machine set ubuntu mac-commands on`, which says the sentence
  above. Then `mac <command>` runs it as the user, in the same folder, with its
  input, output and exit code. Never as root.
- **One thing is on: opening a web address.** `xdg-open https://…` opens the
  Mac's browser, which is how command-line tools sign in. Only `http` and
  `https`, and not more than a few a minute.
- There is no setting that turns it on for all machines at once: it would also
  hold for the next one, made to try something out.
- Nobody is asked for each command: a question that comes often is answered
  without reading.

*Considered:* on by default. It is the more pleasant demonstration. For a home
that is writable the difference is smaller than it looks (1), but not for a
machine made with `--no-share`.

*To check:* that the request can only come from the machine it claims, since
the agent hands it over.

### 8. When it stops

[ADR 0010](0010-memory-comes-back-by-stopping.md) keeps the VM while a machine
runs. A machine always runs `init`, so "runs" would mean for ever, and one
forgotten shell would cost the Mac the VM's memory until it restarts.

- **A machine is in use while** any of these is true:
  1. a shell or an SSH connection is open;
  2. something started from a shell is left running, also after it was closed:
     `tmux`, a server in the background;
  3. it listens on a port that reaches the Mac;
  4. a connection to one of its ports is open.
- **Otherwise it stops after `idle.after`,** the same five minutes, and with
  the last machine and container so does the VM. It is a clean shutdown.
- **The next shell or SSH connection starts it.** A request for its name does
  not, and gets a page that says it is asleep: a tab left open must not wake it
  (ADR 0021).
- **Both are settings too:** the time, which exists, and whether machines stop by
  themselves at all. A machine can differ.
- **`--keep-running`** is for what the rule cannot see, a cron job or a service
  without a port. Such a machine starts with the VM, and keeps it up.
- **What the user sees:** Running, Asleep or Off, and for one that runs, why:
  "In use: port 5432 (postgres)". Off is what `poweroff` or
  `hidecore machine stop` leave, and only the user ends it.
- Before a freeze ([ADR 0010](0010-memory-comes-back-by-stopping.md), point 2),
  a machine counts as a container does.

*Considered:*

- *Never stop one by itself.* Nothing to explain, and the promise of an idle
  Mac is gone for whoever makes a machine.
- *Low processor use as idle.* A database that waits looks as idle as an empty
  machine.
- *Freezing the machine's cgroup.* No processor time, and all of its memory.

*To check:* that a stop and a start stay short enough not to be noticed. If a
start takes more than two seconds on the Intel Mac, the default is discussed
again.

### 9. Disk

- **One data disk for all.** A machine is a folder in it, with its settings
  beside its files. The app shows what each one takes. There are no limits per
  machine: a full disk is full for everyone, and the app warns before.
- **Deleting** asks for the name to be typed, stops the machine, renames the
  folder, which makes it gone at once, and frees the space in the background.
  The disk image shrinks on the Mac as it does for Docker.
- **Export** is a `tar` compressed with zstd, on the Mac, of a machine that was
  stopped for it: the files with the distribution's own IDs, ACLs, attributes
  and holes, and the settings in one file besides. `docker import` reads it
  too.
- **Import** unpacks inside the namespaces of the machine it makes, so a
  crafted archive reaches nothing outside. It also takes a plain root
  filesystem in a `tar`. The Mac's folders are not in either, and an import
  follows the setting, not a list from the file.
- **A copy** (`hidecore machine copy`) is a stop and a copy of the folder. ext4
  has no cheap one.

*To check:* time and size for a machine of 10 GB; the holes and attributes, by
the test that `hidecore migrate` has.

### 10. On Linux and Windows

- **Holds without a VM (M7):** the images, the init, the user namespace, the
  names, shells, SSH, the rule for idle, export. The user keeps their own UID.
- **Does not:**
  - ID-mapped mounts of a disk need root. Without it, the files are written
    with shifted IDs from `/etc/subuid`, and export shifts them back.
  - The bridge needs root too. Without it, a user-mode network carries the
    traffic.
  - cgroups come from the user's own systemd, by delegation.
  - Mac commands become commands on the host, with the same rule.
  - Stopping an idle machine frees its own few megabytes and no VM.
  - SELinux and AppArmor on the host have a say, and Ubuntu restricts user
    namespaces to programs with a profile.
- **Windows (M8):** the same as on macOS, inside our WSL distribution, if its
  kernel has what ours has.

## Consequences

- An idle machine costs tens of megabytes, as ADR 0005 hoped, and none when it
  sleeps. On Intel Macs the VM still keeps the most it ever used until it stops.
- Creating one needs the network, and takes as long as the distribution's
  mirror does.
- The launcher grows two namespaces, ID maps and a second kind of init. The
  docker environment stays as it is; moving it into a user namespace is a
  decision of its own.
- `EnvironmentKind::Machine` is there already. The guest protocol and the
  control API get the machine's life cycle, a session with a terminal, and the
  ports that it listens on.
- The base image gets GNU `tar` for export and import.
- hideCore depends on registries it does not run, as Docker does.
- Work goes in this order, each step usable: create, start, stop, delete and
  shell for Ubuntu; the other four; ports and names; idle; SSH; export and
  import; Mac commands; the app.

## What the first step showed

Create, start, stop, delete and shell for Ubuntu, on the guest's kernel in QEMU
(emulated, so its times say nothing about a Mac):

- containerd's transfer service pulls and unpacks into our own namespace, and
  `docker images` does not list what it pulled.
- Docker leaves the bridge alone: forwarding is on before `dockerd` starts, so
  it does not set the policy to drop. A machine reaches another one and the
  ports containers publish, and a container reaches a machine. A container's own
  address stays closed to machines, by Docker's rule for its other networks.
- Docker runs in a machine as in any Ubuntu, with overlayfs and the systemd
  cgroup driver, and publishes ports.
- A machine's root could not make a disk's device or mount one, write the
  kernel's settings, raise its own memory limit, make the read-only mounts
  writable (wrong for the Mac's folders, as was found later: see
  [below](#what-holds-a-machine-to-its-folders)), or reach the agent. Vsock has no
  namespaces: what keeps the agent out of reach is a kernel without its loopback
  (`CONFIG_VSOCKETS_LOOPBACK`), which must stay so.
- `systemd-run` expands `$` in what it is given, and has an option against it only
  since version 254. Debian 12 has an older one, so every `$` is doubled.

Then the other four, the same way:

- Debian 13 and 12, Fedora 45, Arch and Alpine 3.25 are made, started, stopped
  and entered. Those with systemd reach `running` with no unit failed.
- **Alpine** says that its start is over by a last line in `inittab`, which writes
  to a file the agent looks at. It is stopped by the signal busybox's init takes
  for `poweroff`. A shell in it is `su -l` with a terminal and a cgroup of its own,
  which ends what the session leaves when the client goes. (Later the agent became the
  user by itself: not every system has `su`.) OpenRC is told that it
  is in a container by the only word it knows for one like ours, `rc_sys="lxc"`.
- A distribution's hard links are many: Arch has more folders with some than a
  process may have open files.

## What the Mac showed

The same step on the Intel Mac with macOS 15.7, with other builds running, so
the times are not a benchmark:

- `hidecore machine start` takes 0.4 s, of which the machine's own system
  0.2–0.35 s, and `stop` 0.2 s. That is far below the two seconds that would
  have reopened the default of stopping idle machines (8).
- In the Mac's folders the user, root and `sudo` each are the owner of what they
  look at. `git init`, `add` and `commit` as the user, with root looking in
  between, worked 20 times of 20. A shell opens in the Mac's current folder,
  also on an external disk.
- A machine reaches the internet and the ports that containers publish, and a
  container reaches a service in a machine.
- `stop` of the whole engine with a machine running takes 2 s and shuts it down
  in order.
- Right after the engine starts, Docker takes connections before its containerd
  runs. The agent waits for both.

## Arch Linux ARM

Added last, and tried in QEMU with the arm64 guest that CI built:

- The archive's signature is an RSA key's of version 4 over SHA-512. The agent
  reads that one kind and refuses every other: some two hundred lines and the
  `rsa` crate, not a whole OpenPGP. The key in hideCore is the one whose
  fingerprint the project's site has over TLS.
- A good signature stays good for ever, so whoever is on the way of plain HTTP
  could hand out an old archive. One signed before the archive of August 2026 is
  refused. A new archive needs no new hideCore.
- Nothing is unpacked before the whole of it is checked. More than 2 GB is not
  taken at all: how long it is says the server, before anything is checked.
- A download that breaks, or whose server says nothing for 30 s, goes on where it
  was, if the server still has the same file. The mirror is asked for the rest and
  for the signature, not the address that led to it: another mirror may have
  another archive.
- The archive is a computer's system: 1.4 GB of its 2.1 GB are a kernel, its
  modules and firmware. They are not unpacked, and their packages are removed so
  that no update brings them back. Its root has a password that everybody knows,
  which is locked, and its user `alarm` makes way for the Mac's.
- `pacman` puts its downloads in a Landlock sandbox, which the VM's kernel does
  not have. That part is off, as in Arch's own container image; the user of their
  own and the filter of system calls stay.

## What holds a machine to its folders

The first version mounted the Mac's folders from inside the machine's namespaces.
Its root could then make a `:ro` folder writable with one `mount -o remount`, as
the Mac confirmed. Since then:

- **The VM's rights mount them,** before the machine's namespaces are made
  (`machine/gifts.rs`). The kernel locks the limits of what comes from above: a
  machine's root can neither lift one nor take a mount off another to see what is
  under it, also not in a second bind mount or a namespace of its own.
- **A folder in another is mounted on it there,** each with what was chosen for it:
  a `:ro` project in a writable home stays read-only, and a writable one in a `:ro`
  home stays writable.
- **No machine sees `~/.hidecore`,** whatever it is given: an empty folder is over
  it. It has the data disk, and with it every other machine's files and every
  volume, and the keys for SSH. A list that names it, or a folder in it, is not
  followed there.
- Paths are resolved among the Mac's folders only: a machine that may write could
  put a link in the place of one, and who follows it now has the VM's rights.
  Folders are told apart by what they are, since the Mac's disk ignores case.
- What is mounted on a folder goes when the Mac puts another folder in its place, as
  `rm -rf` and a new `git clone` do. A `:ro` folder in a writable one is writable
  then until the machine starts again. The machine cannot bring this about: to it the
  folder is busy. Errors of the Mac's file server do not do it either.
- A test tries all this as a machine's root, and CI runs it. On the Intel Mac the same
  was tried against Apple's file server: nothing got through, also under another
  spelling of the names, after a machine had moved the folder above a `:ro` one,
  read 60,000 files and used up the VM's memory.

**What this does not hold back.** A machine that may write to the home folder can
still change `~/.zshrc`, `~/.ssh/config`, a launch agent or any program there, and so
run what it likes on the Mac when that is next used. The cover keeps such a machine
from the others' data by the short way. It is no fence around the Mac: for that, give
a machine `:ro` folders, or none. Containers are not held to any of this: `docker run
-v ~:/x` gives all of the home folder, as with any Docker.

## Ports and file events

Added after the first step, and tried in QEMU:

- **Ports.** The agent reads `/proc/PID/net/{tcp,tcp6,udp,udp6}` of the machine's
  init, once a second at most and only when the machine's cgroup has used the
  processor since. A connection is made from a thread that has entered the
  machine's network, so what listens on its `127.0.0.1` only is reached too.
- UDP does not say of a port that someone listens on it. Those from 32768 are left
  out: Linux gives them to programs that only ask, for a name for example.
- A container publishes a port because it was asked to; a machine only happens to
  use one. So a container's goes first, and one that a program on the Mac has is
  left to it. It has to be looked for: macOS lets a socket on `127.0.0.1` take the
  connections from one that listens on every address. The number is tried again
  every five seconds, and `hidecore machine list` says "taken" meanwhile.
- **File events.** `/proc/PID/fdinfo` has for each inotify watch the file system and
  the kernel's handle of the file. `open_by_handle_at` opens it, and its link in
  `/proc/self/fd` is the path.
- But a watch does not hold a name. FUSE forgets one as soon as the server's
  answer is a second old and nobody has the folder open, and after that the
  handle opens nothing. The guest's kernel has a patch for it,
  `0002-fuse-watched-files-keep-their-names.patch`. What is forgotten because
  memory is short, the agent remembers from before.
- Only what is directly in a watched folder is passed on: `node_modules`, which
  watchers leave out, costs nothing in the machine.

## Sleeping machines

Point 8, tried in QEMU:

- **What a shell left running** is, with systemd, whatever is in the user's part of
  the machine's cgroups but for the user's own systemd and its message bus: those
  end by themselves ten seconds after the last session. In Alpine it is what is
  left in the cgroup of a session.
- So a session ends with its program, and not with what that left behind: `tmux`
  and a server in the background stay. A client that goes away without a word
  ends what was at its terminal, as closing any terminal does.
- **The daemon decides,** since it has the setting and knows which ports reach the
  Mac. A machine that goes to sleep is no use of the VM: with the last one it stops
  at once, not after the same time again.
- **What a machine has chosen** is in its `machine.json`: its folders, its ports, and
  `keep_running`, which is yes, no, or as `machines.sleep` in `config.toml` says.
  `hidecore machine set` changes them.
- A machine that ran when the VM stopped, one that sleeps and one that was turned
  off are told apart: of those to be kept running, only the last does not start
  with the VM.

## Machines in the app

A section of their own, under Linux. The list is there also while the VM is
stopped: the daemon remembers it. What a machine has chosen is changed beside it
at once, and its folders say that they wait for a restart, with a button for it.
Making one goes on while something else shows. The folders all machines see, each
with whether they may write to it, and whether machines sleep are in Settings. The
menu-bar item has every machine, with its shell, its pages, and start or stop.

## Names of machines

- A machine's ports are those it listens on, so a name leads to a server from about
  a second after that starts, and there is no label to say which is meant.
- A request for one that sleeps or is off gets a page that says so, and starts
  neither the machine nor the VM. One that is to be kept running is waited for.
- A port that has pages keeps a machine awake also when something else has its
  number on the Mac: the name leads to it.
- In Alpine OpenRC did not start what needs the network, nginx for one, as no
  service had set it up. It is told that the network is there.

## SSH

Point 6, tried in QEMU with OpenSSH's own `ssh`, `scp`, `sftp` and `git`, into all
five distributions:

- The machine's `sshd` has the connection as a socket, not as two pipes: it uses
  its input for both ways. It speaks first, so the agent waits for that before it
  says that all is well, and else hands on what the server has against its
  configuration.
- It runs with the machine's own configuration but for the keys, for passwords,
  which nobody has, and for forwarding, which Alpine turns off and editors need.
- **The keys** are in a folder that the agent fills before the machine starts, and
  never after: from then on the machine's root could put a link there. The host key
  is beside the machine's files, so a machine that was made before this has one
  too, and nothing the machine does changes it. The key pair is made as the daemon
  first starts a machine or hears of one.
- **What a machine says of itself is not trusted.** Its root chooses the name of its
  user, which goes into a file that every `ssh` on the Mac reads. A name with more
  than letters, digits, dots and dashes leaves the machine out of that file.
- An SSH connection counts as a shell: it starts a machine that sleeps and keeps it
  awake. Closing the window ends what was at its terminal, and what was left in the
  background stays, and keeps the machine awake too.
- `~/.ssh/config` gets its one line only from `hidecore ssh setup`, which asks, or
  from the button in the app. The line goes to the top, since after a `Host` it
  would be for that one only, and a file that is a link stays one.
- On the Intel Mac macOS's own `ssh` does all of it, also with the app in a folder
  with spaces. It wakes a machine and the VM in 3.7 s.
- One connection may have 1000 sessions, and not OpenSSH's ten: an editor has one for
  each terminal and task, and the ssh libraries that some bring along do not make
  another connection.
- **Editors:** Zed and VSCodium work on Ubuntu, Fedora, Arch and Alpine, tried on Linux.
  Alpine has `libstdc++` for that, which the servers of VS Code's family need. VS Code
  itself and JetBrains' IDEs were not tried ([spike](../spikes/m6-editors.md)).
- In the VM the agent raises how many files one user may watch: by itself the kernel
  goes by the VM's memory, and an editor on a large project needs more.

## Mac commands

Point 7, tried in QEMU with a Linux host in the Mac's place:

- **Who asks is known by the way it comes, not by what it says.** Each machine has
  a socket of its own in a folder that only its mounts have, and the kernel says
  which range of users the program at the other end is of. Both have to fit. A
  machine that is allowed handed the folder of its socket to another one on purpose:
  that one could connect, and was refused. A privileged container with the VM's
  processes and network finds no such folder.
- **The Mac listens for nothing.** Vsock has no namespaces, so a port on the Mac
  could be reached by every machine and container, each saying what it likes of
  itself. The daemon connects to the agent instead, is told that somebody asked, and
  fetches it.
- **Who may is only on the Mac,** in `~/.hidecore/commands.json`, which no machine
  sees, and is looked up at each command. The guest is not told: it could only
  repeat it. A file that cannot be read allows nobody.
- Taking it away ends what still runs. A machine that is deleted loses it, and one
  that is made begins without, whatever one of its name had.
- Only the machine's user and its root can ask, not its services: a web server that
  was broken into has no business on the Mac.
- `mac` runs the command through the user's login shell, for the `PATH` a terminal
  has, and passes each word on as it is. It is in the same folder only if the machine
  has that one from the Mac, and else in the home folder: `/etc` there is another.
  Never as root: `sudo mac` is the user too, and a daemon that runs as root runs none.
- The daemon's log has the name of each command and not its arguments, which may be
  secrets.
- **Web addresses** are checked on the Mac, more strictly than a browser reads them:
  what two programs could read differently is refused. Five a minute for each
  machine. `xdg-open` for anything else is the distribution's own, if it has one.
- `mac` and `xdg-open` are the agent's own binary, by a link in `/usr/local/bin` that
  is not put over anything the user has there.
- What this does not hold back: a machine that is allowed can lend its way to
  whoever it likes, as any program on the Mac can.
- Nor does it hold back a container started with `--privileged`. That one can become
  root of the VM, which was tried, and the VM's root can enter any machine: while one
  is allowed, such a container can run commands on the Mac too. Other containers and
  machines cannot.
  Nothing cheap and sound narrows that. Closing the way that was tried
  (`/proc/sys/kernel/core_pattern`) leaves the others: such a container also has the data
  disk (`/dev/vdb`, read from one as a try), with the files of every machine, and may
  load programs into the kernel. Refusing commands while one runs fails too, since it can
  leave something behind in a machine's files. Users of its own for the Docker
  environment would hold it, and break what `--privileged` is for. What is sound is
  another VM for the machines that are allowed, which costs its memory a second time.
  So the sentence shown where commands are allowed says it: "So can a container started
  with `--privileged`."
- A session has `BROWSER=xdg-open` unless the user's profile sets another, for programs
  that look for a browser themselves and see no desktop, as Python's do.
- Tried on the Intel Mac: the user and never root, exit codes, words, pipes, 50 MB
  through one, a terminal with its size and Ctrl-C, zsh as the login shell, the same
  folder, and an address in the browser. What runs ends when it is no longer allowed,
  when its window is closed and when the machine stops. The switch in the app does
  what it says. Not tried yet: fish, a command-line tool's own sign-in, and a folder
  that macOS asks about.

## What the owner chose

On 2026-12-22, as proposed, and with the folders as a setting besides.

| | Chosen | The other way |
|---|---|---|
| 1. The Mac's files in a machine, until Settings says otherwise | Home and `/Volumes`, writable | Nothing until a folder is named |
| 2. The user's number inside | 1000 | 501, as on the Mac, without user services |
| 3. Commands on the Mac from a machine | Off, only web addresses open | On |
| 4. A machine nobody uses, until Settings says otherwise | Stops after five minutes | Runs until told to stop |
| 5. hideCore's Docker inside a machine | Not there, a switch for each machine: its socket is root in the docker environment | There from the start |
| 6. Arch on Apple silicon | From Arch Linux ARM, checked by its signature | Not offered |
