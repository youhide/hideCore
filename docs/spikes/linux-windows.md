# Windows of Linux programs: what a compositor gives, and what a window costs to send

For [ADR 0040](../adr/0040-linux-programs-have-windows-of-the-computer-s.md). December 2026, in a container
of Fedora 45 on a cloud VM with four processors (Xeon at 2.1 GHz), with no screen and no graphics processor:
everything was drawn in software. No Mac and no real desktop took part. The files are in `linux-windows/`.

## What a program gets from the desktop

`wayland-info` lists the protocols that a compositor offers. Each was asked twice: by the socket that every
program of the user's has, and by a second one that a small program (`context.rs`) got with
`wp_security_context_v1`, the protocol by which sandboxes say that a program is to be trusted less.

| Compositor | Protocols | With a security context |
|---|---:|---|
| KWin 6.8.4 | 63 | 56 |
| sway 1.12 (wlroots 0.20) | 55 | 35 |
| Mutter 51.2 | 40 | not offered |
| Weston 15.0.2 | 21 | not offered |

What the context takes away:

- KWin: the clipboard without a window (`ext_data_control`), made-up input (`org_kde_kwin_fake_input`),
  pictures of the screen (`zkde_screencast`), the list of windows, and what is drawn over the lock
  screen.
- sway: pictures of the screen, made-up keys and mouse, the clipboard without a window, the list of
  windows, the lock screen, panels and input methods.

Mutter offers none of these to anybody. What is left everywhere is what a window needs, the clipboard while
the window has the focus, and drag and drop.

## What programs redraw

A sway of 1920×1200 with nothing on the screen but the program, which connected by the second socket. All
three opened their windows there. From the program's own log (`WAYLAND_DEBUG`): how much of its
window each frame says is new.

| Program | While | Frames a second | Said to be new, a frame |
|---|---|---:|---:|
| foot, a terminal | idle | 0 | |
| | typing | 10 | 1 kB |
| GNOME Text Editor (GTK 4, drawn with cairo) | idle | 0 | |
| | typing | 21 | 9.3 MB: all of it |
| | page after page | 38 | 9.3 MB: all of it |
| Firefox | idle | 0 | |
| | page after page | 49 | 8.8 MB: all but its bar |

So what a program says is new cannot be believed: with each letter the editor names the whole window. Sent
as it is, that is 200 to 430 MB a second.

## What compressing gives

One whole picture of 1920×1200, 9.2 MB, on one processor:

| Picture | LZ4 | | zstd, level 1 | |
|---|---:|---:|---:|---:|
| foot | 46 kB | 13.6 GB/s | 7 kB | 10.1 GB/s |
| Editor | 556 kB | 3.0 GB/s | 64 kB | 6.0 GB/s |
| Editor, a page on | 605 kB | 2.6 GB/s | 65 kB | 4.8 GB/s |
| Firefox with the same text | 517 kB | 3.3 GB/s | 58 kB | 5.2 GB/s |

They all show the same line of text again and again, which zstd finds and LZ4, which looks back 64 kB, does
less. Real pages compress less than this, and photographs and films hardly at all: neither was tried.

## With hideCore, on Linux

Fedora 45 with SELinux, as a VM without a screen, and hideCore as a user installs it. For each desktop the number
of globals that `wayland-info` counts in a machine:

| Desktop | How | Globals | In a machine and in a container |
|---|---|---:|---|
| sway 1.12 | the second socket | 35 | a terminal opened its window, which sway knew as `al`, the machine's name, and as `containers` |
| KWin 6.8.4 | the second socket | 59 | reached |
| Mutter 51.2 | a second name for its own | 41 | reached |
| Weston 15.0.2 | none, and `hidecore status` says why | 0 | |
| Weston, with `[desktop] without_limits` | a second name for its own | 21 | reached |

- Pictures of the screen, made-up keys and the like were not among sway's and KWin's.
- A machine's switch, turned off, took the socket away and left the window that was open. Turned on, the same
  machine reached the desktop again. All of it with no new start.
- The desktop was ended and started again: the machine and the container, which had run on, reached the new
  one.
- A machine made with `--no-share` had none until its switch was turned on, and with `enabled = false`
  nobody had one.
- Machines were Alpine 3.25 and Debian 13, whose window stood under its own name, and which reached the desktop
  after a stop and a start too.
- The desktops looked at nobody's user ID, though those of a machine are others than the desktop's.

`scripts/check-desktop.sh` does the part without a machine again, with KWin, sway and Mutter in a container.

## On Windows, as far as it went

On one Windows PC with WSLg 1.0.79, in a distribution made for this. WSL's own compositor answered nobody
there, in our box or outside of it: it took the connection, never answered `get_registry`, and ended with signal 11 after
about 102 s, again and again. It seemed to wait for `msrdc.exe`, WSL's program on the Windows side. So all but the last
point is from a second copy of WSL's Weston, started by hand.

- **From our box, a container and a machine** (user ID 1000) a program drew a window of 1920x1200, with its picture in a
  memfd: 229 to 231 pictures in 4.0 s. A program for X11 worked too, through WSL's Xwayland.
- **With the folder of the sockets read-only** in the box, making and deleting files there was refused, and drawing went on
  as before.
- **It offers no `wp_security_context_v1`.** `weston_rdprail_shell` is in the list, but binding it was refused. Binding
  `weston_screenshooter` ended the connection.
- **With no window open** it took about 124 MB in Linux, 96 of them for Xwayland, and `msrdc.exe` took 47 MB on Windows for
  each distribution. This is from the compositor that was stuck: a healthy one may differ.

## The way to a Mac

Tried on 2026-12-25 on the Intel MacBook Pro of 2018, with the signed 0.8.0 and the Mac in ordinary use. A program in a
container answers each request of four bytes with as many bytes as it asks for, which do not compress. The way is that of a
published port: Docker's network, the agent, vsock, the daemon, and a socket on `localhost`. A window's stream would
have fewer steps. Three runs were alike; this is the second.

| Asked for | Median | 95 % | Worst |
|---|---|---|---|
| 4 KB, a letter's tile | 2.1 ms | 2.3 ms | 2.7 ms |
| 40 KB, a line | 2.5 ms | 2.7 ms | 2.9 ms |
| 0.55 MB, a window of 1920×1200 with LZ4 | 5.8 ms | 6.5 ms | 7.2 ms |
| 2.2 MB, four times that, as on a Retina display | 9.9 ms | 10.3 ms | 10.6 ms |
| 9.2 MB, a window that is not compressed | 23.6 ms | 24.6 ms | 24.7 ms |
| 4 KB, while another stream has 30 of the 2.2 MB each second | 1.7 ms | 3.2 ms | 5.6 ms |

One stream carried 421 to 535 MB/s. Thirty whole Retina windows a second are 66 MB. So the way is wide enough, and a letter
need not wait behind a window that is on its way. Drawing, compressing, unpacking and showing it come on top, and were
not tried.

## Larger programs on a Mac

On the Intel Mac, with an Alpine machine and 12 of its processors, at twice the pixels. The Mac was in use by other builds.

| Program | From the command to its window |
| --- | --- |
| Mousepad (GTK 3) | 1.4 s |
| GNOME's text editor (GTK 4) | 3.2 s, 1.0 s drawing by itself |
| GTK 4's gallery | 9.7 s the first time, then 2.9 s, 2.0 s drawing by itself |
| Kate (Qt 6) | 1.1 s |

GTK 4 draws with OpenGL, which Mesa plays on the processor. `GSK_RENDERER=cairo` has it draw by itself:

| | Mesa | By itself |
| --- | --- | --- |
| The gallery anew at another size, 1,450 to 1,632 points wide | 0.1–1.3 s | 0.1–0.3 s |
| The text editor while it scrolls, of one processor | 87–91 % | 16–26 % |
| Its memory | 213 MB | 97 MB |

What is lost: the shadow below a header is not drawn where the text scrolls.

GTK 4 leaves out the sizes that came while it was drawing, and draws only the last: the compositor needs no queue for them.

## Not tried

- On Windows: a window on its desktop, the keyboard, the mouse and the clipboard. There is no `wl_seat` without
  `msrdc.exe`.

- On macOS: a window there, how it feels, and the whole time from a key to the letter. The way over was
  tried on an Intel Mac only.
- X11 programs, sound, and drawing with a graphics processor.
- GNOME, KDE or sway on a real screen. All of them ran without one.

## Again

`context.rs` needs the crates `wayland-client`, `wayland-protocols` with `client` and `staging`, and `rustix`
with `pipe`. Built for musl it is the `ctx` in the folder that the container sees as `/w`:

```bash
docker build -t linux-windows docs/spikes/linux-windows
docker run --rm --network none --cap-add SYS_NICE --security-opt seccomp=unconfined --shm-size 1g \
  --user 1000:1000 -e HOME=/tmp --tmpfs /run/user/1000:uid=1000,mode=700 -v "$PWD/w:/w" \
  linux-windows bash /w/globals.sh
```

The way to a Mac, with hideCore running there:

```bash
docker run -d --rm --name way -p 127.0.0.1:17000:7000 -v "$PWD/docs/spikes/linux-windows/way-server.py:/s.py:ro" \
  python:alpine python -u /s.py
python3 docs/spikes/linux-windows/way-client.py 17000
```
