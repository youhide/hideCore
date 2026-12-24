# Install hideCore

hideCore is for macOS, Windows and Linux. It is free, and asks for no account.

## On a Mac

macOS 13 or later. With [Homebrew](https://brew.sh):

```bash
brew install --cask youhide/tap/hidecore
```

Or download
[hideCore for macOS](https://github.com/youhide/hideCore/releases/latest/download/hideCore-macos.dmg),
open it, and drag hideCore to Applications.

The same app is for Macs with Intel and with Apple silicon. It is newer on Apple silicon: if something
is wrong there, [tell us](https://github.com/youhide/hideCore/issues).

Open hideCore. macOS may say that it runs in the background: that is how Docker works while its window
is closed.

### The command line from the download

Once hideCore was open, terminals have the `hidecore` command, and `docker` if you had none: open a new one.

```bash
hidecore status
```

### Folders macOS asks about

When a container first mounts a folder on another disk, or in Documents, Desktop or Downloads, macOS asks
whether hideCore may read it. The container waits for your answer. It asks once.

## On Windows

Windows 11, or Windows 10 from version 2004 on, with an Intel or AMD processor. Windows on Arm is not
possible yet. It was tried on Windows 11 only: if something is wrong on Windows 10,
[tell us](https://github.com/youhide/hideCore/issues).

hideCore runs Linux in **WSL 2**, which is part of Windows. If yours does not have it, open a terminal as
administrator, run this, and restart the computer:

```powershell
wsl --install --no-distribution
```

Then take the file that ends in `-windows-x86_64-setup.exe` from the
[latest release](https://github.com/youhide/hideCore/releases/latest). See
[that it is ours](#windows-says-that-it-does-not-know-the-publisher), and open it. It installs hideCore for you
alone, and asks for no administrator.

In WSL hideCore has a distribution of its own, with the name `hidecore`. Your other distributions, and which one
is the default, stay as they are.

### Windows says that it does not know the publisher

hideCore for Windows is not signed, so nothing in the file tells Windows who made it, and Windows warns of it.
The warning is right to ask. What answers it is the file's checksum: see it before you open the file.

Some browsers hold the download back until you say that you want it. Edge may say that the file "isn't commonly
downloaded". To have it in its folder, where you can check it, choose **More actions**, **Keep**, the arrow beside
**Delete**, and **Keep anyway**. That does not open it.

Then, in the folder you downloaded it to:

```powershell
Get-FileHash .\hideCore-*-setup.exe
```

The release has a file `SHA256SUMS`. The line there with the same name must have the same letters and digits;
capitals do not matter. **If they differ, delete the file, and do not open it.**

If they are the same, the file is the one we made: open it. A window may say "Windows protected your PC". It
has **Run anyway** under **More info**.

Some computers let nothing run that is not signed, such as many of a company. hideCore cannot be installed there.

### Commands in this guide

They are the same in PowerShell, but for three things:

- For the folder you are in, `"$PWD":/app` is `"${PWD}:/app"`.
- Where two commands have `&&` between them, the PowerShell that comes with Windows wants a `;`.
- `~/.config` and `~/.hidecore` are in your user folder, `C:\Users\you`.

### Where things are

| | |
| --- | --- |
| The program | `%LOCALAPPDATA%\Programs\hideCore` |
| Containers, images and volumes | the distribution `hidecore`, whose disk is in `%LOCALAPPDATA%\hideCore\wsl` |
| Settings | `%USERPROFILE%\.config\hidecore\config.toml` |
| What hideCore wrote down | `%USERPROFILE%\.hidecore\logs` |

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

On Ubuntu the first start asks for a password, once: it lets AppArmor know hideCore. A system without
`pkexec`, as some servers are, cannot ask: hideCore then prints what to do as root instead.

## What Linux needs

Current distributions have all of this:

- Linux 5.11 or later, with version 2 of the kernel's cgroups.
- glibc 2.35 or later, as in Debian 12, Ubuntu 22.04 and Fedora 36.
- systemd, or [oxinit](https://github.com/youhide/oxinit) 0.2.3 or later, for the user: hideCore is a
  service of yours, not of the system. With an older oxinit it runs too, but does not come back by itself
  if it breaks. With another service manager, have it start `hidecored` in a cgroup that is yours.
- `newuidmap` and `newgidmap`. The packages bring them. For an AppImage, install `uidmap` on Debian and
  Ubuntu, or `shadow-utils` on Fedora.
- For the window, the libraries `libxcb` and `libxkbcommon-x11`, and Vulkan's. The packages bring them,
  and most desktops have them. For an AppImage, on Debian and Ubuntu
  `sudo apt install libxcb1 libxkbcommon-x11-0 libvulkan1`, and on Fedora
  `sudo dnf install libxcb libxkbcommon-x11 vulkan-loader`. The command line works without.
- A range of IDs for your user in `/etc/subuid` and `/etc/subgid`. Most systems give one to each new user.

It was tried on Debian 12 and 13, Ubuntu 22.04 and 26.04, and Fedora 45, on Intel and AMD
processors, and on Debian 13 on an ARM one, in a virtual machine.

## What is different on Linux

There is no virtual machine: containers run on your own kernel, without root.

- hideCore ends when you log out. To keep your containers running: `loginctl enable-linger`.
- The first [Linux machine](machines.md#the-first-one-on-linux) asks for your password, once.
- [Names](ports.md#names) are on port 7080.
- The app's menu is in the tray, where the desktop has one. KDE and Ubuntu do. Other GNOME desktops
  need the AppIndicator extension. Without a tray, closing the window quits the app, and containers go on.

## Next

[First steps](index.md) shows how to send your Docker commands to hideCore.
