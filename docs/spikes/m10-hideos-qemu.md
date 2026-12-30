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

## Not tried

KVM, how fast it is, sound that is heard, a window, other versions of QEMU (the other sound card for those before
8.2 is from its documentation), what `free-page-reporting` gives back, passt under Ubuntu's AppArmor, and Windows.
