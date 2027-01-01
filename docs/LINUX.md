# hideCore on Linux

Docker without a VM and without root: it runs in a box of the user's own namespaces
([ADR 0028](adr/0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md)). Linux machines
run in the same box ([ADR 0031](adr/0031-on-linux-a-machine-has-ids-of-its-own.md)).

## Installing it

Every [release](https://github.com/youhide/hideCore/releases) has these packages, for x86_64 and
aarch64 ([ADR 0029](adr/0029-linux-packages-carry-one-folder.md)):

| | |
| --- | --- |
| Debian, Ubuntu and others with `apt` | `sudo apt install ./hidecore_VERSION_amd64.deb` |
| Fedora and others with `dnf` | `sudo dnf install ./hidecore-VERSION-1.x86_64.rpm` |
| Any of them, without root | `hideCore-VERSION-x86_64.AppImage`: make it executable, and open it |

Then open hideCore, or run `hidecore start`. The first time, that also makes the Docker context
`hidecore` the one in use; an installed Docker stays as it is, and `docker context use default`
goes back to it.

The AppImage copies hideCore to `~/.hidecore/app` and runs from there. The first time, its window
says what starting does, and waits for you to start it; from then on, opening it starts hideCore.
What comes after its name goes to the command line: `./hideCore-VERSION-x86_64.AppImage status`.
After that, `~/.hidecore/bin/hidecore` is the same command.

The app tells of a new version. An AppImage downloads it and takes its place when you say so,
which stops the containers; Docker starts again those with a restart policy. The file has to be in
a folder you can write to, and keeps its name. A `.deb` or an `.rpm` is installed over the old one:
containers go on meanwhile, and `hidecore start`, or opening the app, changes to it.

### Taking it away

`sudo apt remove hidecore` or `sudo dnf remove hidecore`. With an AppImage:

```bash
~/.hidecore/bin/hidecore leave
```

and delete the file. Containers, images and volumes stay in `~/.hidecore`; `hidecore delete`,
before any of this, deletes those. If the AppImage asked for a password, its AppArmor profile is
`/etc/apparmor.d/hidecore-` and your user ID.

## What the computer needs

| | |
| --- | --- |
| Linux 5.11 or later, with version 2 of the kernel's cgroups | Every current distribution has them. |
| glibc 2.35 or later | Debian 12, Ubuntu 22.04 and Fedora 36 have it. Tried are Debian 12 and 13, Ubuntu 26.04 and Fedora 45. |
| For the window: `libxcb.so.1`, `libxkbcommon-x11.so.0` and `libvulkan.so.1` | The packages ask for them. An AppImage that misses one of the first two says so, on the screen too. |
| systemd, for the user | hideCore is a service of the user's: `hidecore.service`. |
| `newuidmap` and `newgidmap` | The packages ask for them. For an AppImage: the package `uidmap` on Debian and Ubuntu, `shadow-utils` on Fedora. |
| IDs in `/etc/subuid` and `/etc/subgid` | Most systems give a new user 65,536 of each. |
| For images of another processor: Linux 6.7 or later, or the package `qemu-user-static` | From 6.7 on the box has emulators of its own. Before, those of the computer count in it. |

On Ubuntu, AppArmor keeps programs it does not know from making namespaces. The `.deb` brings a
profile for hideCore. With an AppImage the first start asks for a password to add one, or, where there is no `pkexec`, prints
it with what to do as root.

## Machines

`hidecore machine create ubuntu`, or the + in the app's Machines. Each machine has 65,536 user
IDs of its own, which are nobody's on the computer. The first one asks for a password, to have
4,194,304 of them set aside in `/etc/subuid` and `/etc/subgid`: 64 machines' worth. It asks this
once. The engine then starts again, which stops the containers that run. Where nobody can ask,
hideCore shows the command, and after it

```bash
hidecore machine allow
```

does the rest.

- **A machine that is given a folder has you in it.** Its user is then you on the computer too.
  Without that it could not write there as you. What breaks out of such a machine can do what
  you can. By default machines get the home folder: `--no-share`, or Settings, says otherwise.
- **Its own home is `/home/NAME.machine`,** since the computer's `/home/NAME` may be there too.
- **Which IDs the data belongs to is in `~/.hidecore/ids.json`.** hideCore starts only with those,
  whatever else `/etc/subuid` and `/etc/subgid` come to have.
- The IDs stay set aside when hideCore goes. `/etc/subuid` and `/etc/subgid` have a line each.

## Building it

The guest comes from the Guest workflow, and everything else is built in a container:

```bash
scripts/fetch-guest.sh target/release-guest
```

```bash
scripts/package-linux.sh VERSION target/release-guest
```

The packages are in `dist/`. For development, `scripts/bundle-linux.sh` makes only the folder,
from a guest built here ([`guest/`](../guest/README.md)); `pasta` is then the computer's own
(package `passt`), unless the guest's folder has it:

```bash
scripts/bundle-linux.sh guest/out/x86_64 ~/hideCore
```

```bash
~/hideCore/bin/hidecore start
```

## What is different from the Mac

- The app's menu is in the tray, where the desktop has one: KDE does, Ubuntu's GNOME too, and
  other GNOMEs with the extension AppIndicator. There closing the window leaves the app in the
  tray, and opening hideCore again brings the window back. Without a tray, closing the window
  quits the app. If the tray goes while the window is away, the window comes back by itself.
  Containers run on either way.
- The app is drawn with the computer's fonts. Where it has none of those that GPUI looks for, or
  no DejaVu Sans Mono for logs and code, the app uses its own DejaVu, cut down to Latin letters
  (166 KB, `scripts/subset-fonts.sh`).
- Containers see the home folder, `/tmp`, `/mnt`, `/media` and `/run/media`. `[shares]` in
  `config.toml` says otherwise.
- `[vm]` limits the engine as a whole: `memory` and `cpus` are the most that everything in it
  may use together, and without them there is no limit. `disk` means nothing here.
- Names are on port 7080, and a container cannot publish a port below 1024, unless the computer
  lets users have those (`net.ipv4.ip_unprivileged_port_start`).
- A port that Docker chooses by itself (`-p 80`, `-P`) is from 20000 to 32767. Docker's
  usual ones are among those that Linux gives outgoing connections, and from inside the box it
  cannot see which of them are taken.
- `docker info` tells the processors and the memory of the computer: there is no VM of another
  size. The limits of `[vm]` hold all the same.
- Containers can be limited in memory, processors and processes, but which processors one runs on
  (`--cpuset-cpus`) Docker leaves out with a warning, and Activity has no column for the disk:
  systemd does not let a user's services have those by itself. This does, as root and for every
  user, from the next login on:

  ```bash
  sudo mkdir -p /etc/systemd/system/user@.service.d
  ```

  ```bash
  printf '[Service]\nDelegate=cpu cpuset io memory pids\n' | sudo tee /etc/systemd/system/user@.service.d/delegate.conf
  ```

  Limits for one disk (`--device-read-bps`) do not work either way: the box has none of the
  computer's disks.
- `hidecore logs --engine` is `--vm` on the Mac, and in a machine `host-exec COMMAND` runs a
  command on this computer, as `mac COMMAND` does there. Each takes the other's name too.
- `hidecore migrate --from default` copies from the Docker that a distribution's packages
  install. That one lets in only root and the group `docker`.
- There is no menu bar with an app's menus. About, the welcome page and looking for updates are
  in Settings, and the keys are the same with Ctrl in the place of Command; Ctrl+B shows and
  hides the sidebar.
- Removing a package runs `hidecore leave`. On the Mac it is run by hand, unless Homebrew
  removes the app.
- It ends when the user logs out. `loginctl enable-linger` keeps it.
- What containers write as root belongs to the user. What they write as another user belongs to
  one of the IDs in `/etc/subuid`, which `hidecore delete` knows how to remove.

## Checking it

`scripts/check-box.sh` tries on a running hideCore what
[SECURITY.md](SECURITY.md#on-linux) promises, and 3,000 connections at once.
`scripts/check-machine.sh` does it for machines: it makes two, gives a program their user IDs
and none of their other walls, and sees what it can reach. `crates/hidecore-guest/tests/escape.rs`
tries the same without a running hideCore, as root.
