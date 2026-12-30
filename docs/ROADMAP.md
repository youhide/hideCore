# Roadmap

Every milestone ends with something that works and can be used or measured.
Order matters more than dates.
Releases have numbers of their own: each takes what is ready.

What gets in is decided by one question: **does it get hideCore closer to
being the only engine the owner needs on their Mac, and then on Linux and
Windows?** The goals are free, native, fast and cross-platform.

The machines that decide "done":

- **Apple silicon (M5):** the reference. hideCore becomes its only engine
  when the [acceptance suite](#acceptance) passes there.
- **Intel MacBook Pro 2018 (macOS 15):** the development machine, and the
  check that Intel keeps working ([ADR 0009](adr/0009-apple-silicon-first.md)).

## M0: foundation

- [x] Architecture, roadmap, benchmark method and ADRs.
- [x] Cargo workspace with `hidecore-core` (configuration, paths, model,
      client protocol) and `hidecore-platform` (what the host can do); the
      other crates come with their code.
- [x] CI on Linux and Windows: formatting, clippy and tests (no macOS runner:
      macOS is checked on the Macs).
- [x] `hidecore-bench baseline`: cold start, container start, idle CPU and
      memory, written as JSON ([bench/README.md](../bench/README.md)).
- [ ] Baseline: OrbStack, Docker Desktop and Colima measured on both Macs with
      the [benchmark method](BENCHMARKS.md), before hideCore exists. The numbers
      to beat.

## M1: hello VM (the risky spike)

Prove the hard parts before building on them.

- [ ] Boot a Linux kernel and initramfs with Virtualization.framework from
      Rust, on Intel and on Apple silicon, signed with the virtualization
      entitlement. *Intel done (2.4 s to the agent); Apple silicon is
      tried with the first usable build.*
- [x] `hidecore-guest` as PID 1 answers over vsock.
- [x] VirtioFS share mounted at the same path in the guest.
- [x] Pause and resume the VM; measure how long resuming takes (about 1 ms).
- [x] Memory balloon: measure how much memory comes back to macOS, and how fast.
      *None, on Intel: see [the spike](spikes/m1-hello-vm.md).*
- [x] Decide how memory goes back to macOS: by stopping the VM
      ([ADR 0010](adr/0010-memory-comes-back-by-stopping.md)).
- [x] Cold boot under a second to the agent: 0.8–0.9 s on the Intel Mac
      (no `DEBUG_WX`, an LZ4 kernel).
- [x] A minimal kernel configuration, built up for Virtualization.framework's
      devices rather than trimmed from `defconfig`, and checked against
      Docker's needs.
- [x] Check whether discards on the data disk shrink the file on the Mac (they do).
- [x] `guest/`: kernel and initramfs built reproducibly for arm64 and
      x86_64 in CI, and booted there in QEMU.
- [x] Record what was learned: [docs/spikes/m1-hello-vm.md](spikes/m1-hello-vm.md).

## M2: Docker works

- [x] The guest system: a read-only base image with Docker's static build
      ([ADR 0011](adr/0011-the-guest-system-image.md)).
- [x] The `docker` environment: `dockerd` and `containerd` in a system container
      in the guest.
- [x] `hidecored`: the per-user daemon, with the control API.
- [x] `hidecored` as the app's launch agent, started by the CLI
      ([ADR 0013](adr/0013-the-daemon-is-the-app-s-launch-agent.md)).
- [x] Folders on other disks readable by the launch agent: macOS's
      permission for hideCore, asked for and granted once.
- [x] The Docker socket proxy, with wake-on-connect.
- [x] The `hidecore` Docker context
      ([ADR 0007](adr/0007-coexist-with-other-engines.md)).
- [x] The cold start measured and cut: from a powered-off VM, `docker
      version` answers in 2.1–2.5 s on the Intel Mac, where it took 2.8–3.7 s
      ([results](spikes/m2-docker.md)). The one-second goal of
      [ADR 0010](adr/0010-memory-comes-back-by-stopping.md) is checked on the
      M5 with M3's first build.
- [x] `docker run`, `docker compose`, `docker buildx` (BuildKit, its
      container driver, git sources) work unchanged.
- [x] Published TCP ports reach `localhost` on the Mac (every interface only
      when the container asks for an address).
- [x] Published UDP ports.
- [x] Bind mounts at the same paths, from every home, other disks and the
      temporary folders.
- [x] Images for the other architecture through `binfmt_misc`: amd64
      through Rosetta where the Mac has it, the static QEMU user emulator
      otherwise, so hideCore never depends on Rosetta
      ([ADR 0014](adr/0014-other-architectures-through-binfmt-misc.md)).
      arm64 images verified on the Intel Mac; Rosetta on the M5.
- [x] `hidecore` CLI: `start`, `stop`, `status`, `logs`, `config`, `delete`.
- [x] Bundled `docker` CLI, Compose and buildx plugins, for Macs without them.

## M3: Docker on the Mac, ready for daily use

- [x] Idle: the VM stops when unused with no container running, and, when
      asked (`idle.freeze = "no-traffic"`), pauses with containers that get
      no traffic; the next connection boots or resumes it (1 ms on Intel).
- [ ] Memory reclamation through the balloon, with its measured limits documented.
- [x] File events from the Mac reach watchers in containers, in about 40 ms:
      hot reload works ([ADR 0015](adr/0015-file-events-reach-containers.md)).
- [x] A single mounted file that is replaced on the Mac (an atomic save, `git
      checkout`) is the new one in the container too, without a restart (ADR 0015).
- [x] Hybrid folders, opt-in per project, for `node_modules`, `target`, `.venv`
      ([ADR 0017](adr/0017-hybrid-folders-through-an-oci-runtime.md)).
- [x] `hidecore migrate --from orbstack | docker-desktop`: images and volumes
      ([ADR 0016](adr/0016-migrating-between-docker-engines.md)). *Run from a
      real OrbStack: 22 images and 10 volumes, 27 GB, every file the same. Not
      yet run from Docker Desktop.*
- [ ] Optional takeover of `/var/run/docker.sock`, through a helper, and back. *The first
      one made macOS itself end, and was withdrawn before any release
      ([ADR 0034](adr/0034-docker-s-usual-socket-leads-to-hidecore-when-asked.md)).*
- [x] Menu-bar item: state, start and stop, pages and shells of what runs,
      the machines, quit. The app stays there when its window is closed.
- [x] An About window: the version, who makes hideCore, and where to find and
      support it.
- [x] Releases from the Mac: `scripts/release.sh` builds the universal app with
      the guest that the Guest workflow built and booted, signs all of it with
      Developer ID, the bundled Docker tools too, notarizes it and publishes.
      *0.1.0 is out, since 2026-12-22: 311 MB to download, 559 MB installed.
      Before its tag, that very file was installed with the cask on the Intel
      Mac, used and removed.*
- [x] The licenses of what the app carries (Docker's tools, the kernel and the
      programs of the guest), in the app, and their sources on the release's
      page ([ADR 0025](adr/0025-licenses-are-read-from-what-is-packaged.md)).
      *The guest's part ran on the real image for x86_64, the app's on Docker's
      real Mac programs in a folder laid out as the app. The Guest workflow and
      the scripts on a Mac have yet to run with it.*
- [x] Homebrew cask `hidecore` in `youhide/homebrew-tap`, moved to each new
      version by the tap's own `update.yml`, as `hideterm` is. *Installed, started and removed on a Mac from a
      signed build, which stopped the engine and took its launch agent back.*
- [x] Updates as in hideTerm: the app checks GitHub's latest release and
      replaces itself; the guest image updates with it
      ([ADR 0022](adr/0022-the-app-replaces-itself-whole.md)). *Tested on
      Linux with a pretended app, and on a Mac from one signed version to the next,
      with containers running. GitHub's part was a server on the same Mac.*
- [x] [Website](https://hidecore.app/), in hideTerm's style, published
      whenever `site/` changes.

## M4: the desktop app, and the first build on the M5

The M5 runs hideCore only once it is a complete app: menus, the dashboard,
updates on its own. So the app comes before the rest, and with it the first
checks on Apple silicon.

GPUI, with hideTerm's visual identity ([ADR 0002](adr/0002-gpui-and-the-hideterm-identity.md)).

The design starts from hideTerm's settings window and grows it into an
app: the same
sidebar (sections with an icon, the chosen one filled with the accent), the
same rows and cards, colors from the same `Colors` ratios, and on top of
that what a dashboard needs: tables that sort and filter, a detail pane, and
live numbers. One row at the top is the title bar and the toolbar: the
window's buttons and the one that hides the sidebar, the section's title and
its search, then the open item's name and actions.

The sidebar, grouped:

- **Docker:** Projects, Containers, Images, Volumes, Networks, Builds.
- **Kubernetes** (while it is on): Pods, Services.
- **Linux:** Machines.
- **General:** Activity (what each container and machine costs, live),
  Serial Ports (on a Mac, once turned on), Settings.

- [x] Projects first: a Compose project as one item, with its services,
      merged logs, domains and actions.
- [x] Containers, images, volumes, networks, builds and machines: search,
      sort, start, stop, restart, delete, and a detail pane (ports with a
      link to `localhost`, mounts, environment, labels, inspect).
- [x] Live logs and stats, for each container and for all together in
      Activity, with what the VM itself costs the Mac.
- [x] Volumes and images browsable as files, read only: folders, text files,
      and copies saved on the Mac and shown in Finder
      ([ADR 0020](adr/0020-the-agent-reads-volumes-and-images.md)).
- [ ] Shells open in hideTerm when it is installed, with the container's name
      and color; in the default terminal otherwise. *The default terminal
      works, or another chosen in Settings. hideTerm opens them from 0.1.18 on:
      on macOS hideCore finds it by itself, not tried together yet; on Linux
      and Windows it does where the version can be read, tried only on Linux,
      with a stand-in.*
- [x] Settings writing `config.toml` without losing its comments. What the engine
      only reads at its start has an Apply, which starts it again and says first
      what that stops.
- [x] Onboarding: at the first start, `docker` goes to hideCore and is there in
      new terminals
      ([ADR 0030](adr/0030-docker-commands-go-to-hidecore.md)). One page
      shows how the start goes, copies images and volumes from the engine that was
      used before, and explains the pages' names and macOS's question about folders.
      It opens again from Settings and the Help menu.
- [ ] On the M5, with the app installed from a release: the boot, a cold
      `docker version` within a second
      ([ADR 0010](adr/0010-memory-comes-back-by-stopping.md)), amd64 images
      through Rosetta ([ADR 0014](adr/0014-other-architectures-through-binfmt-misc.md)),
      and the balloon and saving the VM's state measured.
- [ ] Acceptance suite passes on the M5; benchmarks published, losses included.

## M5: networking and visibility

- [x] `<project>.hidecore.localhost`, `<service>.<project>.hidecore.localhost`
      and `<container>.hidecore.localhost`, without `-p`
      ([ADR 0021](adr/0021-local-domains-are-names-under-localhost.md)).
- [ ] Containers reachable by IP from the Mac.
- [ ] Local HTTPS for those domains
      ([ADR 0027](adr/0027-local-https-is-asked-for-and-limited-to-our-names.md)): with the
      user's own certificate, and through a local CA the user installs. *The first is
      done; the CA waits for a trial on the Mac and the owner's word.*
- [x] What each container and machine really costs in memory and CPU, and what the
      VM's memory goes to ([ADR 0026](adr/0026-memory-is-shown-by-who-holds-it.md)).
      *In Activity and in `hidecore status --memory`; compared with the VM's
      process on the Intel Mac.*
- [x] Networks that replace certificates: the engine trusts what was added to the computer, and
      has the files of `~/.docker/certs.d`
      ([ADR 0032](adr/0032-the-engine-trusts-what-the-user-added.md)). *Tried on Linux; to be
      tried on a Mac.*
- [ ] VPN compatibility: measure the NAT attachment against common VPNs; build
      the userspace network stack if it fails.
- [ ] Lazy copy of hybrid-storage folders back to the Mac, for editors.

## M6: Linux machines

How they work is decided in
[ADR 0023](adr/0023-linux-machines.md).

- [x] `hidecore machine create ubuntu`, `hidecore shell ubuntu`: on the Intel
      Mac a machine starts in 0.4 s and stops in 0.2 s, with systemd, a user with
      the Mac user's name and the Mac's folders.
- [x] Ubuntu, Debian, Fedora, Arch and Alpine: on the Intel Mac each is made in
      7 s (Alpine) to 31 s (Fedora), its packages included, and has a shell, the
      user, the Mac's folders and the network.
- [x] The ports a machine listens on, on the Mac's `localhost`, and the Mac's
      changes for what a program in a machine watches: Vite and chokidar reload
      about 40 ms after an edit on the Mac.
- [x] A machine that nobody uses goes to sleep, and the next shell starts it:
      with the VM asleep too, 3 s on the Intel Mac.
- [x] Machines in the app: a list, one up close, making and deleting them.
- [ ] Arch on Apple silicon, which is another project's (ADR 0023, 2). *Works in
      QEMU; not yet tried on a Mac.*
- [ ] systemd inside, the user's name and home, the Mac's files at the same
      paths, and Mac commands from inside, for a machine that is allowed them.
      *Done on the Intel Mac; not yet tried with a tool's own sign-in.*
- [x] Machines reachable by name (`ubuntu.hidecore.localhost`), and on port 80.
- [x] `ssh ubuntu.hidecore`, and `scp`, `sftp`, `git` and tunnels over it.
- [ ] VS Code, Zed and a JetBrains IDE in a machine, over `ssh`. *Zed and VSCodium work on
      Ubuntu, Fedora, Arch and Alpine, on Linux. VS Code itself and JetBrains' IDEs ask for a
      license, and wait for somebody who has one.*

## M7: Linux host

- [x] The Linux backend: a hideCore-owned `dockerd` without root, in a box of
      namespaces that takes the VM's place (ADR 0028). *Tried in QEMU on
      Ubuntu 26.04 and Fedora 45; no real computer yet.*
- [x] Linux machines as system containers in the same box, each with user IDs of
      its own, which the first one asks for (ADR 0031). *Tried in QEMU on
      Ubuntu 26.04 and Fedora 45, with all five distributions; no real computer
      and no arm64 yet.*
- [x] The app and the CLI work the same as on macOS. *Every command and page tried in
      QEMU on Ubuntu 26.04, on X11 and on Wayland (sway). What differs, and why, is in
      LINUX.md.*
- [x] The menu bar's item in the tray, with the same menu. *Tried with Ubuntu
      26.04's GNOME, KDE Plasma 6.6 and, without a tray, Fedora 45's GNOME, on
      Wayland in containers, and on X11 with Ubuntu's.*
- [x] Packages: `.deb`, `.rpm` and AppImage, for both processors, built when a
      version is tagged (ADR 0029). *x86_64 tried in QEMU:
      installed, used and removed on fresh Ubuntu 26.04 and Debian 13 (`.deb`,
      AppImage) and Fedora 45 (`.rpm`). The aarch64 ones are built on GitHub
      and have not run yet.*
- [x] Updates: an AppImage replaces itself, and a package tells of a new
      version (ADR 0022). *Tried from one version to the next on Ubuntu 26.04 in
      QEMU, with containers running and a stand-in for GitHub.*
- [x] The app opens on a computer without fonts, or with others than those that GPUI looks for:
      it carries DejaVu, cut down. *Tried without any font, with only Open Sans and with only
      Noto Sans, on X11 and on Wayland.*
- [x] Docker keeps registry passwords in the desktop's keyring. hideCore is the program
      that Docker asks (`docker-credential-secretservice`), and offers itself only where the
      keyring is there and unlocked, as Docker uses such a program as soon as it finds one.
      What another engine left as `credsStore` in Docker's settings fails no pull. *Tried
      with Ubuntu 26.04's GNOME keyring in a container: login, push and logout, passwords
      exchanged with Docker's own program, and pulls without a keyring, with a locked one
      and with a broken one. In Plasma 6.8 on Fedora 45, in a virtual machine, with KDE's
      keyring (the `.rpm` and the AppImage) and with GNOME's (the `.rpm`): login, push and pull,
      unlocking on the screen, and the package removed. With GNOME's also a question that is
      refused. In hideOS, with its own keyring: login, push and pull, also after a restart.*

## M8: Windows host

Decided in [ADR 0033](adr/0033-on-windows-the-box-runs-in-a-wsl-distribution.md).

*In hideCore since 0.6.0, tried on one Windows 11 computer with an x64 processor and WSL 3.
Not tried: Windows 10, a computer that slept, and Windows on ARM.*

- [x] The WSL2 backend: a hideCore-owned distribution running the same guest
      agent and environments.
- [x] Docker on a named pipe; Docker context set up.
- [x] Ports, shares and file events measured and fixed where WSL2 falls short.
- [ ] Certificates that were added to Windows reach the engine, as on the others. *Built, and in
      0.6.0. Not yet tried with a certificate of a company's own.*
- [x] Linux machines on Windows, in the app and with `machine`, `shell` and `ssh`, `host-exec`,
      and `migrate`. *Tried with Alpine, Arch, Fedora and Ubuntu, with Docker in three of them;
      not with a computer that slept.*
- [x] `hidecore delete` on Windows, for all that hideCore keeps there. *Tried with a container, a
      machine and the app in use: nothing of it was left, and nothing else had changed.*
- [x] Space goes back to Windows when the user asks for it: the file of hideCore's disk grows and
      does not shrink. `hidecore compact` and the app's settings do it, with a copy first where a drive
      has the room. It needs WSL 3.0.1, which can compact one distribution alone, and holds up new
      terminals of the others meanwhile. *Tried on disks of 7 and 64 GB, and on the small one ended in
      the middle of the copy, of the compaction and of the look afterwards: 3,401 files, the containers
      and a machine were the same. In the app on one of 4 GB, also with the window closed meanwhile.*
- [x] An installer, `hideCore-<version>-windows-x86_64-setup.exe`, as
      hideTerm's: Inno Setup, for the current user, with no administrator
      prompt of its own, in the Start menu, with a stable download name. A newer
      one upgrades an installed copy. It
      says so where WSL2 is missing: turning that on does need an administrator.
      Removing it stops hideCore and keeps its data, as on macOS.
- [ ] The app updates itself in place, with the installer, which the Release workflow builds. It
      needs a signature, or SmartScreen warns. *Tried from 0.5.0 to 0.5.1 on a Windows computer,
      with installers that the workflow's own scripts made: containers, volumes, machines and
      settings came through, and a changed or cut download was refused. The workflow makes the
      installers since 0.6.0, and the app's own button brought 0.5.1 there. An installer ended by
      force in the middle leaves the reason for the app to show, and the next one clears up.*

## M9: The app does, and not only shows

Every page of the app can be worked in, without a terminal. What an item can do is in its
buttons, in a menu under the right mouse button and by the keyboard; what a page can make is
behind its **+**, and in the middle of the page while it is empty.

- [x] **What all pages share, first part:** the context menu, by the right button and by the
      keyboard; the **+** and its form, for every page that makes something; *Copy Name* and
      *Copy ID* everywhere.
- [x] **The icon in the menu bar or the tray** moves while hideCore starts or works, and tells
      when a container came up or failed. On Windows it has the taskbar's color and size.
- [x] **What all pages share, second part:** work that takes time shown while it goes, with its
      output, and stopped by the user; *Delete Unused…*, which first says what goes and how much
      space comes back.
- [x] **What all pages share, third part:** several items chosen at once, by the mouse and by
      the keyboard, and done to together.
- [x] **No page of commands.** What it had to copy is done by the app: *Settings* says where
      `docker` goes and changes it, copies Docker's address for other tools, has hideCore sleep
      or wake up, and shows the logs. The commands themselves are in the guide.
- [x] **Projects.** + opens a Compose file or its folder and starts it. Menu: open each
      service in the browser, logs of all services, the folder, the Compose file, pull and
      recreate, delete with or without the volumes.
- [x] **Containers.** + runs an image: name, ports, folders and volumes, variables, network,
      restart policy. Menu: open in the browser, shell, logs, files, pause, rename, make it
      again with other settings, its image, its project.
- [x] **Images.** + pulls one, for a chosen processor. Menu: run, pull again, tag, push, save
      to a file, load from one, what uses it.
- [x] **Volumes.** + makes one, empty or from a file. Menu: its files, duplicate, export to a
      file, what uses it. Containers that write to it are paused or stopped meanwhile, if the
      user says so.
- [x] **Networks.** + makes one: name, subnet, whether it reaches outside. Menu: connect and
      disconnect containers.
- [x] **Builds.** + builds a folder: Dockerfile, tag, processors, arguments. Menu: build
      again, the image it made, its folder, its output; the cache's size, and clearing it.
- [x] **Volumes, without the network.** The engine's own agent copies, exports and imports a
      volume (ADR 0044). No image is pulled for it, so it works offline.
- [x] **Machines.** + makes one. Menu: its pages in the browser, its files, the computer's
      folders that it sees, the `ssh` command, a snapshot, a copy of it. *The menu was tried on
      Linux, with machines in a virtual machine.*

## M10: hideOS

[hideOS](https://youhide.github.io/hideOS/) is this project's sibling: a sealed Linux
workstation system with [oxinit](https://github.com/youhide/oxinit) as its PID 1. It is one more
system in *New Machine*, with its editions, Minimal and Workstation, where the others have
releases. It starts with an ADR and a trial of each part, after Windows (M8) is on `main`.

There are two ways to have it, and the app says which one a machine is:

- **Light**, as every machine is today: hideOS's own files and oxinit on hideCore's kernel. It
  starts at once, sees the user's folders and shares the memory, on macOS, Linux and Windows. It
  has no boot of its own, so neither the seal nor the updates that go back by themselves: hideCore
  brings a new image, and keeps `/etc`, `/var` and `/home`.
- **Whole**: a virtual machine of its own that starts as a computer does, from UEFI
  through hideBoot, with the seal, the updates and the way back, and the desktop in a window. It
  is there on Macs, and is to come to Windows and Linux.

| | Light | Whole |
|---|---|---|
| Mac, Intel | waits for the image | works |
| Mac, Apple silicon | waits for the image | offered, and nobody has seen it there yet |
| Linux | waits for the image | built on QEMU, to be tried with KVM |
| Windows | waits for the image | the same, in WSL 2, to be tried |

- [ ] **The image.** hideOS is already at `ghcr.io/youhide/hideos`, by edition and channel. For a
      light machine hideCore needs it without kernel, firmware and modules, which are most of
      Minimal's 1.25 GB, and signed or named by its digest. In hideOS.
- [ ] **For ARM.** *hideOS publishes its installer for aarch64 since version 168, tried in QEMU, and New
      Machine offers it on Apple silicon. Left: a look at it on such a Mac.*
- [ ] **Minimal, light:** oxinit as a machine's init (ready, sessions, sleep, stop), the user,
      folders, ports, names, `ssh` and *Files* as in the other machines.
- [ ] **An SSH server in hideOS,** off until asked for, with keys only. In hideOS.
- [ ] **Workstation, whole:** installed on a disk of its own without questions, shown in a window
      that gives the size, the keyboard, the pointer, sound and the clipboard; folders of the Mac;
      its own amount of memory, said before it is made; snapshots before an update. *Tried on the
      Intel Mac: it starts in 3.4 s and can be used, without 3D
      ([spike](spikes/m10-hideos.md)). Built: it is on the Machines page, in the menu bar and in
      `hidecore machine`, with its window, its choices and its end. One is made in *New Machine*:
      its installer is fetched and does its work without questions, tried with the real one: from
      nothing to its first start in two minutes, without the download. hideOS publishes that
      installer, and with its version 132 all of it worked on the Intel Mac, also turning off at
      the login screen, so New Machine offers it. 140, with Linux 7.3, installs, starts and
      turns off there too. The power button is lost on a system that is still starting: hideCore
      then says that it is still on, and it has to be pressed again. Left: an update inside it, sound, the
      clipboard, the Mac's folders, resizing and snapshots.*
- [ ] **Workstation, whole, on Linux and Windows**
      ([ADR 0050](adr/0050-whole-hideos-on-linux-and-windows-through-kvm.md), proposed): the
      same machine in QEMU with KVM, with its window drawn by hideCore. Tried first on Linux, then
      in WSL 2 on a Windows computer, where it runs in a virtual machine within one. *Built for
      Linux: the installer, the machine, its window and New Machine work with hideOS 132 by
      emulation ([spike](spikes/m10-hideos-qemu.md)). Nobody has seen it with KVM, so it is not
      offered yet.*
- [ ] **From elsewhere.** A hideOS machine is reached from another computer over SSH, and its
      screen too, only when the user turns that on, and never open to the network without a key.
- [ ] **A hideOS computer in hideCore.** One on the network is shown beside the machines: its
      containers through Podman's socket (ADR 0039), a shell, its state, and the update that waits.

## Next, in this order

Each starts with an ADR. What needs no Mac goes on beside the milestones above. Windows
(M8) comes before Kubernetes and all that follows it here.

- [x] The OCI runtime: `runc`, `crun` and Youki measured side by side, in time, memory and
      what breaks. `runc` stays, and is the only one
      ([ADR 0036](adr/0036-runc-stays-the-oci-runtime.md)).
- [ ] Snapshots and clones, of machines first and then of volumes
      ([ADR 0037](adr/0037-a-snapshot-is-a-clone-of-the-machine-s-files.md)). *The first step is
      there: snapshot, back, copy and forget, for machines, in the command line and the app. Tried
      in QEMU on Debian 13 (ext4, copies) and Fedora 45 (Btrfs, clones), and on an Intel Mac (ext4,
      copies), also when it is given up or killed in the middle. The Mac's disk that clones is
      there too: tried in QEMU, with power cuts, and on an Intel Mac. Volumes have the same, and their containers stand still or stop for it
      ([ADR 0051](adr/0051-a-volume-s-snapshot-is-taken-while-its-containers-stand-still.md)): tried
      on Debian 13 with PostgreSQL, in the command line and the app, also killed at every step, and
      in the command line on an Intel Mac, where the app's pages were only looked at.*
- [ ] Kubernetes (k3s) as an environment, off until asked for
      ([ADR 0038](adr/0038-kubernetes-is-k3s-on-our-docker.md)). *On, off and delete are there, in
      the command line and in the app's Settings, and the app has the pages Pods and Services.
      A load balancer and a node port answer on this computer's loopback, and every service with pages has
      a name under `k8s.hidecore.localhost`, also while the engine is paused, tried on Fedora and an Intel Mac. The ports
      and the app's part were tried on Windows. With nothing of the user's in it, the cluster pauses until it is
      used, tried on Fedora, an Intel Mac and Windows.*
- [ ] Remote engines over SSH, in the app and through a context of their own
      ([ADR 0039](adr/0039-remote-engines-through-the-user-s-ssh.md)). hideOS's computers (M10)
      need them. *It is there: add a server in Settings, choose it in the
      sidebar, see its lists, details, logs and builds, do there what Docker alone is needed for,
      see what its containers use, open a shell in one, and answer what SSH asks. Tried on Linux
      against a real `sshd` and Docker on the same computer, also with a delay of 100 ms. SSH's
      questions were tried on a Mac too. Windows has a way of its own, tried on a
      Windows computer against a server on the same one. Missing: a real network, sleep, and a jump
      host there.*
- [ ] Windows of graphical Linux programs, shown on the host
      ([ADR 0040](adr/0040-linux-programs-have-windows-of-the-computer-s.md)). *On Linux, and on a Mac by a
      switch in Settings, off until asked for: tried on an Intel Mac with `foot`, `xterm`,
      Mousepad, GTK 4's gallery, GNOME's text editor and Kate, with made-up keys and mouse, and by nobody's hand yet.
      Missing: Windows, Apple silicon, sound, and 3D on a Mac.*
- [ ] `/dev/kvm` in containers and machines, for Android's emulator and virtual machines at full
      speed ([ADR 0041](adr/0041-virtual-machines-in-containers-and-machines.md)).
      Containers have it on Windows and Linux, and machines by a switch of their own. Missing:
      Macs with an M3 or newer. *The switch was tried on Fedora 45, Debian 13 and in the app
      on Linux, and not on Windows. Tried on Fedora 45: a container with `--device /dev/kvm` ran a small VM, one
      without it had no device and could make none, and with the device closed to the user
      hideCore started without it.*
- [ ] A full disk loses nothing. Below 3 GB hideCore says so, and on a Mac and on Windows the engine stands still
      while there is next to no room, and goes on by itself. *Tried on an Intel Mac: a disk got full while a
      container wrote 4.5 GB, and all of it was there in the end. Tried on a Windows computer, with eight files at once:
      the drive kept 1 GB at the least, and the files were whole.*
- [x] The engine's log says when each thing was, in the user's time and how far that is from everybody's. The
      programs of whole computers and of windows write to it too, and it has a limit of 1 MiB, with as much from
      before beside it. What Linux and Docker write down on the engine's console has
      the same limit. *Tried on Debian 13.*
- [ ] Serial ports of the Mac in Linux, for boards and USB serial adapters
      ([ADR 0046](adr/0046-usb-devices-by-the-system-s-own-way.md)). *Built, with a section in the app, its switch in
      Settings and `hidecore device`, and tried with made-up ports on an Intel Mac, in containers and in Linux
      machines. Missing: a real board.*
- [ ] Notifications, for what happens while the user looks at something else
      ([ADR 0049](adr/0049-notifications.md)): a container that fell by itself, a disk that is nearly full,
      Docker that stopped, a new version, a long task that ended. *Built for macOS, Windows and Linux,
      and seen on a Mac and on Windows, with the click that opens a container's logs. Missing: a look at
      them on Linux.*
- [ ] The user's other computers. hideCores on the same network find each other, once that is
      turned on, and two are paired by a number that both show. Each is a Docker context, so
      `docker --context pc build .` works from any terminal.
  - **All of it is set up in Settings,** and off at first: turning it on, pairing, removing, and
    where builds run. The sidebar and the pages show other computers only while one is connected,
    so the app stays as it is for who has one computer. Remote engines over SSH go by the same rule.
  - Builds come first: they run on the other computer, and the image comes back. An x86-64 and an ARM
    computer make images for both without emulation. Machines over there come after.
  - While another computer is shown, its name is on every page and in every question.
  - **Security comes first**
    ([ADR 0045](adr/0045-the-user-s-other-computers.md)): as installed nothing listens, both users
    confirm a pair, a paired computer may only build unless it is given more, and removing it counts at
    once.
  - To decide: `-v ./src:/app` means a folder over there. Ports open there unless they are brought here.
    A build whose computer is asleep runs here instead, and says so.

## Backlog

- MicroVM isolation for untrusted workloads.

## Not planned

- **Virtual machines with a desktop, for any system.** There are good programs for that
  already, and Linux machines (M7) cover the rest. hideOS (M10) is the one that hideCore
  runs so.
- **USB devices other than serial ports.** Each system allows something else, and an Intel Mac nothing, so the
  feature would be another one on every computer
  ([ADR 0046](adr/0046-usb-devices-by-the-system-s-own-way.md)).
- **Android and iOS as hosts.** Neither lets third-party apps create VMs
  (Android's Virtualization Framework needs a system permission), and
  emulating Linux there would be too slow to keep hideCore's promise. GPUI
  does not run there either. A remote companion app could come one day,
  after remote engines, as a separate product.

## Acceptance

hideCore is ready to be a machine's only engine when, on that machine:

1. Every project the owner runs today starts with the same commands and works
   the same way (the list lives in `bench/acceptance/`).
2. Hot reload works in those projects.
3. No benchmark in the [method](BENCHMARKS.md) is meaningfully worse than
   the best engine measured on that machine, or the regression is understood, documented and accepted.
