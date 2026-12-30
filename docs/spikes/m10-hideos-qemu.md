# hideOS in QEMU on Linux

- **Date:** 2026-12-30
- **For:** [ADR 0050](../adr/0050-whole-hideos-on-linux-and-windows-through-kvm.md)
- **On:** a virtual machine with Ubuntu 24.04 and without `/dev/kvm`, 4 processors. All of it is QEMU's emulation, so
  **no time here says how fast hideOS will be with KVM**.
- **With:** QEMU 8.2.2 (Ubuntu's `1:8.2.2+ds-0ubuntu1.20`), OVMF 2024.02-2ubuntu0.10, hideOS 132 for `x86_64`, passt from
  hideCore's guest.

## The installer

The devices are those of `crates/hidecore-computer/src/linux/arguments.rs`: a `q35` with UEFI, virtio for disks, network,
graphics, sound, console and ports, a USB keyboard and pointer.

| | |
|---|---|
| hideOS's installer asks on `os.hide.Install1` | after 14 s |
| Installed, and off by itself | after 124 s, and 133 s the second time |
| The new disk takes | 3.7 GB of 64 GB |
| The installed system shows its welcome page | in less than 40 s |

The second time it was `hidecore-computer` itself that ran it, from the installer's file to `ended.json`.

- **`bootindex`.** With one for the empty disk only, OVMF ended in its shell and never looked at the installer. Once a
  device has a place in the order, those without are not started from.
- An account, the login, the desktop and a terminal work with the pointer (`usb-tablet`) and the keyboard. hideOS sees
  the sound card. Nobody has heard it.

## Off and on

| What was done | What QEMU says | |
|---|---|---|
| The power button (`system_powerdown`) at the desktop | `SHUTDOWN`, `guest-shutdown` | hideOS asks, and goes on by itself after 60 s: off after 62 s |
| *Restart* in that question | `RESET`, `guest-reset` | hideOS comes back, and its network works |
| `sudo reboot` in a terminal | the same | the same |
| The end of the installation | `SHUTDOWN`, `guest-shutdown` | |

So QEMU is not told `-no-reboot`, and the end of an installation is still told from a restart.

QEMU's process can be gone before the program has read its last word. Both are waited for, or a normal end is
taken for a failure now and then.

## The network

Asked from inside for a server that listens on this computer's 127.0.0.1:

| At | QEMU's own network | passt with `--no-map-gw --map-host-loopback none` |
|---|---|---|
| 10.0.2.2 | **reached** | not reached |
| the gateway | | not reached |
| this computer's main address | | not reached |
| its other addresses | | not reached |

And for one that listens on all addresses, with passt: reached at this computer's other addresses. Its main one is
also hideOS's own, so there hideOS finds itself. A system inside that takes another address reaches it there too, as any
other computer in the network does. How the Mac's NAT does this was not looked at.

A test speaks to passt in frames, in the place of the system inside. It needs `passt` on the `PATH`:

```bash
cargo test -p hidecore-computer -- --ignored
```

With `--map-host-loopback 10.0.2.2` in the place of `none` it fails, as it should.

## Beside hideCore's service

On Debian 13 with systemd 257, with a small script in QEMU's place: the computer goes on while `hidecore.service` is
restarted, and when the daemon is killed, and the new daemon finds it. `systemctl --user stop` of the computer's own
service presses the power button, and it ends well. An `oxinit` was not tried.

## The screen: D-Bus or VNC

Both of QEMU's ways at once on one QEMU 8.2.2, 1440 × 900, each to a small program that says when a picture differs. The
time is from the key's order to the first picture with it. The firmware's shell stands for a guest that answers at once: by
emulation hideOS itself needs most of the time.

| A key's picture, in ms: median (worst) | D-Bus | VNC |
|---|---|---|
| Firmware's shell, both connected | 20.7 (24.7) | 44.6 (48.5) |
| The same, each alone | 28.1 (30.6) | 42.8 (45.3) |
| hideOS's login, after 6 s of rest | 330 (815) | 1,873 (4,290) |
| hideOS's login, while typing | 309 | 327 |
| A terminal in hideOS, while typing | 328 | 299 |

| | D-Bus | VNC |
|---|---|---|
| Text that runs through for 7 s in the shell | 5,658 changes, 2,196 MB | 90 pictures, 70 MB |
| QEMU's processor time for that | 3.6 s | 2.4 s |
| A window dragged in hideOS for 8 s | 5 pictures, 25 MB | 5 pictures, 2–5 MB |
| An idle desktop, beside nobody looking | no more | no more |

Dragging a window says nothing here: hideOS draws less than one picture a second by emulation. That is for KVM to
show.

- hideOS sends its whole picture each time, from two that it draws into in turns. Our window compares, and draws only what
  differs.
- hideOS draws its pointer into its picture, so our window hides its own.
- The offered size arrives in hideOS (first in `/sys/class/drm/*/modes`), and hideOS stays with its own.

## The window

With hideOS 132:

- on X11 (openbox): the login typed on the keyboard, text with symbols in a terminal, the pointer in the right place also
  in a picture that is made smaller, the full screen and back, closing and opening again.
- on Wayland (sway): the pointer, a click and the login on the keyboard, a screen at twice the scale, and the desktop's
  session ending under it. The computer goes on, and shows its window in the next session when asked.

With an idle hideOS desktop the window took 0.01 s of processor time in 30 s, and 25 MB of memory.

## Ubuntu 26.04

In a virtual machine, with QEMU 10.2.1 and AppArmor as installed (`apparmor_restrict_unprivileged_userns` is 1), hideCore where
its package puts it. Without hideOS: an emulator within an emulator is too slow for that. The firmware's shell stood for it.

- **passt works under AppArmor**, hideCore's own and Ubuntu's (`20260120.386b5f5`), and both shut themselves in: namespaces
  of their own, no capabilities, seccomp. The test of the network passes with each. Ubuntu's works because Ubuntu has a
  profile for `/usr/bin/passt`; without that profile it ends at the first packet, as passts of that age do under such a
  rule. hideCore's is newer and needs none.
- Ubuntu's passt drops Ethernet frames that are filled up to 60 bytes. QEMU's card does not fill them.
- Installed without what it recommends, `qemu-system-x86` has no D-Bus display. *New Machine* names
  `qemu-system-modules-opengl` and `ovmf`, and offers hideOS as soon as they are there.
- **A full disk:** the machine's folder on a small file system, and a script in the shell that writes until there is no
  room. The machine stood still, the window, the page and `hidecore machine list` said so. With the file system made
  larger it went on within 4 s, and the script ended without an error.
- passt ended by hand: the window's title and the page say that the network is lost.

## The installation, with the window open

hideOS 132 from its published image, by emulation, 4 processors and 4 GB, on X11: 3 min 21 s from the start to the power-off.
The window was opened after 4 s, closed with its button at 18 %, and opened again. The installer went on, and its lines were
all there. The window closed with the computer, the installer's image was gone, and the first start came up in a window of
the same size, with hideOS's welcome.

`console.log` has the firmware's two or three lines and nothing of hideOS, neither from the installer nor from the installed
system. The machine has `hvc0` and no `ttyS0`, and hideOS 132 names `ttyS0` and `tty0` to its kernel.

## In the packages

The `.deb`, `.rpm` and AppImage for x86-64, as `packaging/linux/package.sh` builds them, beside those of 0.8.0:

| MB (10⁶ bytes) | 0.8.0 | with hideOS |
|---|---|---|
| `.deb` | 142.1 | 144.5 |
| `.rpm` | 154.3 | 157.5 |
| AppImage | 164.2 | 167.9 |

- `hidecore-computer` is 7.3 MB of it, 2.7 MB packed. The rest is what the other programs have grown by.
- The base system had brought 10 MB more, 4.5 MB packed: the compositor and the X server for windows on a Mac, which nothing on
  Linux starts. The packages leave them out.
- `hidecore-computer` and `hidecored` start on a bare Debian 13, without any library for windows. The app does not, as before:
  it needs `libxcb`, `libxkbcommon` and `libxkbcommon-x11`.
- The window opens its libraries late. Each was taken away in turn, in a folder that had only them:

| Without | On X11 | On Wayland |
|---|---|---|
| `libX11`, `libX11-xcb`, `libXcursor` or `libXi` | no window | not needed (tried with `libX11`) |
| `libxkbcommon` | no window | no window |
| `libxkbcommon-x11` | no window | not tried |
| `libwayland-client` | not needed | no window, also where X11 is there |

  Without its window the computer goes on, the app says so, and the log names the library. The `.deb` and `.rpm` ask for all of
  them. Nothing else had named `libXcursor` and `libXi`. The AppImage brings none.

## With KVM, in WSL 2 on Windows

An i7-9700F, WSL 3.0.5 with kernel 6.18.58.1, where `/dev/kvm` is there without any setting. Ubuntu 26.04.1 with
QEMU 10.2.1 and OVMF 2025.11, hideOS 132, 4 processors and 4 GB, 1440 × 900. QEMU was started by hand with hideCore's devices, but
with its own network (`-netdev user`), without sound, and with the display on a private bus. So hideCore's
own program and window were not part of it.

| | In WSL 2 | Intel Mac |
|---|---|---|
| Installation, until it is off | 48 s | about 2 min |
| Later starts | 3.5 s | 3.4 s |
| A key, until the frame is there (in hideOS) | 7 ms, 90 % 12, worst 14 | 14 ms |
| Dragging a window (in hideOS) | 52 frames a second | 29 |

- **Until a client has the picture after a key:** 22 ms over D-Bus (90 % 35), 50 ms over VNC. Dragging: up to 56 pictures a second over
  D-Bus, 34 over VNC. Each over D-Bus is the whole frame of 5 MB, some 300 MB a second.
- **At rest** the desktop takes 0.03 of a processor and the login screen 0.10. While dragging, 1.5 to 1.7.
- **Memory:** 1.0 GB more at the login and 1.3 GB on the desktop, 2.2 GB at the most. Off again, WSL had it back within 3 s, and
  Windows 1 GB of it within 45 s.
- **The power button:** off after 2.1 s at the login. In a session COSMIC asks, and goes off by itself after 60 s.
- **After a pause of the machine its clock stays behind** by as long as the pause was, until it is started again. hideCore
  pauses one only while this computer's disk is full.
- QEMU's own network stood still once, for 8 minutes, in a download of 3.3 GB. hideCore uses passt.

## Not tried

hideCore's own program and window with KVM, sound that is heard, the other sound card for QEMU before 8.2 (it is from the documentation), the installation with the window open on Wayland, a GNOME or KDE session around the window,
the names of the packages outside of Ubuntu (they are from the distributions' lists, and openSUSE's from its
pattern), and Windows.

## The last trial on Windows, before this was dropped (2026-12-30)

In Ubuntu 26.04 in WSL 2, with hideCore's own program and window, on the same PC:

- Names work inside of hideOS: its installer of 1,881,773,582 bytes came by name in 90.7 s, whole.
- It started, was set up to its desktop, took a login, the pointer and keys at a person's speed, restarted from the inside, turned
  off within 2 s of `machine stop`, and started again. Keys that a script typed 80 ms apart or less lost some that came with
  Shift; why is not known.
- QEMU 10.2.1 ended once, some 100 s into that download: `net/net.c:2172: net_fill_rstate: Assertion 'size == 0' failed`. The
  second try went through. In that version `net/socket.c` goes on into `net_fill_rstate` with a size of -1 when a read
  would have to wait. QEMU's main branch returns before that.

Not tried: the window closed and opened again, pausing, deleting, an update from 132 to 140 and back, Wayland, and a window
of Windows' own.
