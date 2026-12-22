# Install hideCore

hideCore is for macOS and Linux. It is free, and asks for no account.

## On a Mac

macOS 13 or later. With [Homebrew](https://brew.sh):

```bash
brew install --cask youhide/tap/hidecore
```

Or download
[hideCore for macOS](https://github.com/youhide/hideCore/releases/latest/download/hideCore-macos.dmg),
open it, and drag hideCore to Applications.

The same app is for Macs with Intel and with Apple silicon. It is built for Apple silicon, and has not
run on one yet: if you have one, [tell us how it goes](https://github.com/youhide/hideCore/issues).

Open hideCore. macOS may say that it runs in the background: that is how Docker works while its window
is closed.

### The command line from the download

Homebrew puts the `hidecore` command in your `PATH`. With the download it is inside the app:

```bash
/Applications/hideCore.app/Contents/MacOS/hidecore status
```

You can do without it: the app has everything for containers. To have it as `hidecore`, add
`/Applications/hideCore.app/Contents/MacOS` to your `PATH`.

### Folders macOS asks about

When a container first mounts a folder on another disk, or in Documents, Desktop or Downloads, macOS asks
whether hideCore may read it. The container waits for your answer. It asks once.

## On Debian and Ubuntu

| Processor | Package |
| --- | --- |
| Intel, AMD | [hidecore_amd64.deb](https://github.com/youhide/hideCore/releases/latest/download/hidecore_amd64.deb) |
| ARM | [hidecore_arm64.deb](https://github.com/youhide/hideCore/releases/latest/download/hidecore_arm64.deb) |

In the folder you downloaded it to:

```bash
sudo apt install ./hidecore_amd64.deb
```

## On Fedora

| Processor | Package |
| --- | --- |
| Intel, AMD | [hidecore.x86_64.rpm](https://github.com/youhide/hideCore/releases/latest/download/hidecore.x86_64.rpm) |
| ARM | [hidecore.aarch64.rpm](https://github.com/youhide/hideCore/releases/latest/download/hidecore.aarch64.rpm) |

```bash
sudo dnf install ./hidecore.x86_64.rpm
```

The package is not signed, and `dnf` says that it skipped that check. `rpm -i` refuses it.

## On any Linux, without root

| Processor | AppImage |
| --- | --- |
| Intel, AMD | [hideCore-x86_64.AppImage](https://github.com/youhide/hideCore/releases/latest/download/hideCore-x86_64.AppImage) |
| ARM | [hideCore-aarch64.AppImage](https://github.com/youhide/hideCore/releases/latest/download/hideCore-aarch64.AppImage) |

Put it in a folder of yours where it can stay, make it executable, and open it:

```bash
chmod +x hideCore-x86_64.AppImage
```

```bash
./hideCore-x86_64.AppImage
```

What comes after its name goes to the command line: `./hideCore-x86_64.AppImage status`. Once it has
been opened, `~/.hidecore/bin/hidecore` is the same command.

On Ubuntu the first start asks for a password, once: it lets AppArmor know hideCore.

## What Linux needs

Current distributions have all of this:

- Linux 5.11 or later, with version 2 of the kernel's cgroups.
- glibc 2.35 or later, as in Debian 12, Ubuntu 22.04 and Fedora 36.
- systemd, for the user: hideCore is a service of yours, not of the system.
- `newuidmap` and `newgidmap`. The packages bring them. For an AppImage, install `uidmap` on Debian and
  Ubuntu, or `shadow-utils` on Fedora.
- A range of IDs for your user in `/etc/subuid` and `/etc/subgid`. Most systems give one to each new user.

It was tried on Debian 12 and 13, Ubuntu 26.04 and Fedora 45, on Intel and AMD
processors, and on Debian 13 on an ARM one, in a virtual machine.

## What is different on Linux

There is no virtual machine: containers run on your own kernel, without root.

- hideCore ends when you log out. To keep your containers running: `loginctl enable-linger`.
- There are no [Linux machines](machines.md) yet.
- [Names](ports.md#names) are on port 7080.
- The app's menu is in the tray, where the desktop has one. KDE and Ubuntu do. Other GNOME desktops
  need the AppIndicator extension. Without a tray, closing the window quits the app, and containers go on.

## Next

[First steps](index.md) shows how to send your Docker commands to hideCore.
