# 0040. Linux programs have windows of the computer's

- **Status:** Withdrawn on 2026-12-30
- **Date:** 2026-12-24

**Withdrawn, and why.** Version 0.8.0 had this on Linux, and it was built for the Mac. It needed another design for each
system: the user's own desktop on Linux, a compositor in the VM, an X server and an app of its own on a Mac, and nothing
yet on Windows. That made the VM's image and hideCore larger, for something that containers and Linux machines do not
need. The code, its trials and the spike are in the branch [`archive/whole-computers`](https://github.com/youhide/hideCore/tree/archive/whole-computers). The settings under `[desktop]` in
`config.toml` may stay there and mean nothing. What follows is the decision as it stood.

## Context

A browser to test in, an editor, a database's own program: some of what runs in a machine or a container has a
window. Today it has nowhere to open it. The user wants to start it in the machine and see it among the other
windows of the computer, not in a second desktop inside of one.

Linux programs draw through Wayland, a protocol over a Unix socket that passes memory between processes. Older
ones speak X11, which Xwayland turns into Wayland. The three systems start from different places:

- On Linux the desktop has that socket already. It is only a question of who gets it, and of what else it opens.
- On Windows, WSL has a compositor of its own, which shows each window on the Windows desktop and gives every
  distribution its sockets ([WSLg](https://github.com/microsoft/wslg)).
- On macOS there is nothing. The programs are in a VM, and no memory is shared with it.

### What was tried

In containers with no screen, on no Mac. The numbers and the scripts are in
[the spike](https://github.com/youhide/hideCore/blob/archive/whole-computers/docs/spikes/linux-windows.md).

- A program that has the desktop's socket can do more than open a window: under sway it can take pictures of the
  screen and make up keys, under KDE it can too, unless the desktop asks. Both offer a second socket for
  programs that are trusted less (`wp_security_context_v1`), and through it none of that is there. GNOME offers no
  such socket, and gives those things to nobody.
- An editor, a terminal and Firefox opened their windows through the second socket as usual.
- A program does not say truly what it redrew: with each letter the editor called its whole window new,
  9.3 MB, some 21 times a second.
- A whole window of text of 1920×1200 is 9.2 MB, and 0.5 to 0.6 MB with LZ4, which took 3 to 4 ms on one
  processor of a cloud VM. A window in which nothing moves sent nothing.

## Decision

### 1. Windows, not a desktop

Each window of a Linux program is a window of the computer's, with its name in the title. There is no
Linux desktop to look into, and none is planned: `ssh` and a remote desktop program do that already.

### 2. Who may open windows

- **A new machine may, unless told not to,** by a switch beside its shared folders (`windows`). It gives less away
  than the folders do: a program can open windows, and read the clipboard while one of them has the focus. A
  machine that is made with `--no-share` is to be apart from the computer, and starts with the switch off.
- **A machine that was there before this came may not,** until the user turns the switch on. Whoever made it did
  not choose this, and it may run what the user does not trust.
- **The switch works at once,** with no new start of the machine. Every machine has the folder for the socket, and
  the socket is in it or is not. Turned off, it takes no window away that is open: it says so, and that a
  new start does. A shell that is open since before does not know the way: a new one does.
- **A container only when it is asked for,** like all that a container gets from the computer. The place is in the
  engine, at the same path everywhere:

  ```bash
  docker run -v /run/hidecore/windows:/run/windows -e WAYLAND_DISPLAY=/run/windows/wayland-0 IMAGE
  ```

- **Never a pod,** and never a machine that was made light for running something else.
- **On Windows nobody, until the user says so once** (4).
- In a machine, `WAYLAND_DISPLAY` is set in every session, and `DISPLAY` where 6 is built.

### 3. On Linux: the desktop's own, by the second socket

- The daemon asks the compositor for a listener with `wp_security_context_v1`, names itself as the sandbox and the
  machine as the program, and gives the listener's socket to the box. It never listens itself: the desktop does,
  and knows whose window it is. There is one socket for each machine, and one for the containers.
- Where the compositor does not offer that and is GNOME's, the box gets the user's socket: a second name for it
  (a hard link), so that the programs reach the desktop and not something of ours. A machine's users are others
  than the desktop's, so the socket is opened to all. Its folder, that of the login, stays closed to them.
- The sockets are below `$XDG_RUNTIME_DIR/hidecore/windows`, in the folder of the login, for a second name can only
  be beside the first.
- Where it is neither, there are no windows, and Settings says why. The user can allow it with a sentence that says
  what it gives away (`[desktop] without_limits`).
- A session with X11 has none: its socket lets every program read every key. The user can still pass it on by
  hand, as with any Docker.
- When the desktop ends its session, the listener goes. The daemon asks again at the next one.

### 4. On Windows: WSL's own

The box is given the sockets that WSL puts into our distribution. Nothing of ours draws there. But WSL then runs a
display server beside our distribution, which takes memory also while nobody has a window. So from 0.6.1 on
`/etc/wsl.conf` in our distribution has `guiApplications = false`, and that stays as it is by default:

- **One setting for the computer turns it on,** "Windows of Linux programs" in Settings and `[desktop] windows` in
  `config.toml`. Until then the switches of the machines are there and say what is missing.
- **It asks first,** because our distribution has to start again for it: containers and machines stop, and those
  with a restart policy come back. The daemon writes the line in the distribution, ends that distribution and no
  other one, and starts it.
- Turned off, it goes the same way back, and the display server is gone.
- What the user turned off for all of WSL in `.wslconfig` stays off. We never write that file, and `hidecore status`
  says that this is why.
- **The box gets the folder of the sockets, and not a socket,** for a display server that crashed makes a new one.
  **It gets it read-only:** everybody may write in that folder, and one machine could put a socket of its own there
  for all the others. Drawing needs no more than that.
- **The daemon asks the display server for its list of protocols,** and says so if no answer comes. A socket that is
  there proves nothing: on the PC of the trial WSL's own took every connection and answered none.
- **It has no `wp_security_context_v1`,** so nothing tells it that a program is to get less. The two protocols of its own
  that were tried, `weston_rdprail_shell` and `weston_screenshooter`, it refuses to programs by itself.

On Linux the setting is there too, and on: nothing runs for it until a program opens a window. On macOS it is there and
off until the user turns it on. A machine's own switch is in the app from then on, since before it would choose nothing.

### 5. On macOS: a compositor in the VM, and a small program that shows its windows

- **In the VM** a compositor of ours, made with [Smithay](https://github.com/Smithay/smithay) (MIT, in Rust), answers
  the Linux programs. It keeps the last picture of each window, compares each new one with it in tiles, and sends
  the tiles that differ, with LZ4. It starts with the first program that connects, and ends some time after the
  last.
- **On the Mac** a program of its own in the app's bundle has one native window for each of theirs. It gets
  windows, sizes, titles, tiles, pointers and the clipboard, and sends keys, the mouse, sizes and what was
  closed. It is not the app, so that closing hideCore's window closes nobody's program, and not the daemon, which
  has no screen. The daemon starts it once for each time that somebody is to show windows, and it inherits its end of
  the stream: there is no path that another program could open. If the user quits it, the programs are asked to close
  their windows, and it goes with the last one. It does not hold up the end of the user's session.
- **Between them** is a protocol of ours in a stream of
  [ADR 0019](0019-every-stream-has-its-own-flow-control.md), as said below. A window has at most two pictures on
  the way: with a slow one the next picture replaces the one that waits.
- **What Wayland means stays in the VM.** The Mac's side knows no Wayland, and so it stays small.
- Pictures have the Mac's pixels: on a Retina display programs draw at twice the size.
- The Mac's keyboard layout goes over with the keys, and ⌘ is what the user chooses, Ctrl at first, so that
  ⌘C copies.
- **Off until the user turns it on.** Until then no socket is there, and nothing of it runs.

**What Smithay costs.** The least compositor that can have these windows, with Smithay 0.7.1 and without its
drawing, was built for the guest: one static program of 1.7 MB, 0.7 MB in the compressed system, of which all is
94 MB. It brings ten crates that hideCore did not have, all under MIT or Apache-2.0, and `libxkbcommon`, a C library under
MIT and licenses like it, which is linked in. The layouts of Linux (`xkeyboard-config`, 3.4 MB) are not needed: the Mac's is
sent.

**The protocol** is in the crate `hidecore-desktop`, which both sides use and which says each message exactly.

- **One stream for all windows.** A message is short, 256 KB of a picture at the most, and those of several windows
  come in turns. So a letter waits for one message of its neighbor's and not for the page, and all that is said
  about windows comes in one order.
- **A message** is two lengths, a head in JSON and bytes. Only pictures and copied text have bytes.
- **The first one has the version** and comes from the Mac, with its screens and its keyboard. Both programs come from one
  release, so another version than one's own is not spoken: each says its own, and the stream ends.
- **Windows belong to the compositor.** A stream that is new gets all that are there, each with its whole picture. So
  the Mac's program can crash, or be replaced by an update, and the Linux programs go on.

| From the VM | |
|---|---|
| `window`, `gone` | A window with its machine, program, title, parent, least and largest size, whether it draws a title bar of its own, and whether it is a menu: all of it, whenever something of it changes |
| `picture`, `parts`, `complete` | The size and scale of the next picture, the rectangles that differ, packed with LZ4 or not, and that it is whole. It says which `configure` it answers, and of a menu where it lies on its parent |
| `cursor` | The pointer over a window: a name, a picture, or none |
| `wish` | The program wants to be moved or resized by the mouse, minimized, maximized or fullscreen |
| `copied`, `not copied` | Text that a program copied, in pieces, or that there was too much of it, or it came too slowly |
| `paste` | A program with the keys wants the text that the Mac has |

| From the Mac | |
|---|---|
| `screens`, `keyboard` | They are others now |
| `configure` | The size, scale and state that a window is to have |
| `taken` | A picture is on the screen. Without it no third one comes, and the program is not asked to draw |
| `focus`, `key` | Who gets the keys, with what is down at that moment; a key by its place, as Linux numbers it |
| `pointer` | Where the mouse is, its buttons, and scrolling, from a wheel or a trackpad |
| `close` | The user closes the window, or a menu and all that opened from it |
| `room` | How far the screen goes around a window, for its menus |
| `clipboard`, `pasted` | Whether the Mac has text to paste, without the text; the text, in pieces, once it was asked for |

- **A refresh of the screen takes one picture,** the newest. A window that nobody sees takes none.
- **The Mac's keys.** ⌘ and Control are Ctrl, the right Option is AltGr and the left one Alt. ⌘H, ⌘M and ⌘\` stay the
  Mac's.
- **The keyboard** is a list of keys, each with the signs that it writes alone, with Shift, with AltGr and with both, dead ones
  among them. The compositor makes from it the layout that Linux programs read. Which key is Ctrl or AltGr is decided on the
  Mac, which sends the code of the Linux key that is meant.
- **One color is one pixel.** Most tiles of a window are, and LZ4 is slow at them on the Mac.
- **The Mac believes nothing.** The crate refuses pictures and messages that are too large or that point outside, and
  the stream ends then.
- **Later, with a new version:** writing with an input method, as Japanese needs it.

**Menus**, and all else that a program opens over its window: lists to choose from, hints.

- **A menu is a window** with a parent and a place on it. Its pictures and its pointer are those of any window. On the
  Mac it has no frame, moves with its parent, and never gets the keys.
- **The compositor places it,** as the program said: beside what was clicked, and turned over, moved or made smaller where
  the screen ends. The Mac says for each window how far its screen goes around it, without the menu bar and the Dock, and
  says so again when the window moves. The place comes with the picture, so both change at once.
- **The keys go to the newest menu that asked for them,** and back to the one before when it closes. Escape is a key like
  any other: the program closes its menu.
- **A click elsewhere closes them:** in the same program that program does it, and in any other window, on a title bar, on
  the menu bar or in another of the Mac's programs we do. They close too when their window loses the keys. A menu of
  a menu closes with it.
- **Only a program that the user is at opens one that takes the keys:** one that has them already, or that the mouse is over. Any
  other's is closed at once.
- **Limits:** a menu counts as one of the program's 128 windows, and 16 can be open one from the other. Nothing lies
  further than 65,536 points from its parent.

**The clipboard** has text and nothing else, 16 MB at the most, in both directions.

- **From the Mac to a program:** the Mac says that it has text, when a window gets the keys and before each shortcut and
  click. The text itself goes over only when a program that has the keys asks for it, so when somebody pastes. A program without
  the keys does not even hear that there is any.
- **From a program to the Mac:** what a program copies while it has the keys goes over at once, since the program may end
  before anybody pastes it. It can still be pasted after that. If it is no text the Mac keeps what it had. If it is
  more than 16 MB it does as well, and beeps.
- **From one program to another** it goes without the Mac, with all its kinds, pictures too, while the one that copied is there.
- **Nobody waits for ever.** A program has ten seconds to give or take each piece. It has 8 pastes under way, and all have
  32. The compositor writes only into pipes and sockets, never into a file that a program names.
- **What is copied is never in a log.**
- **Without a window there is no pasting.** `wl-copy` and `wl-paste` open one of a single point for a moment, as on other
  desktops that have no other way for them. A way around the keys would be one for every program in the background.
- **Not in it:** pictures and files, dragging and dropping, and the second clipboard of the middle button.

**The compositor** is the program `hidecore-compositor`.

- **The agent starts it** with the first program that connects, and it ends half a minute after the last one. The agent makes
  the sockets that programs connect to and keeps them, one for each machine and one for containers, and hands them over with
  the stream to the Mac (`handover.rs`). Before the Mac has said what screens there are, nobody is served.
- **A program that finds no compositor waits in its socket.** The agent sees it there without taking it in, and tells the
  daemon that somebody waits, with a new number each time. The daemon answers with the stream to the Mac's program, and only
  then the compositor starts. If nobody answers within half a minute, or the Mac's program ends before it served anyone,
  those who wait are turned away, as by a desktop that is not there.
- **The sockets** lie in `/run/windows` of the VM, in a folder for each machine and one for containers. They are at
  `/run/hidecore/windows` in a machine, and in a container that asks for that folder. The folders are root's, read-only where
  they are mounted, and there from the VM's start, so that windows can be turned on without starting anything again.
  They are empty while windows are off, and a machine's is while its own switch is.
- **When the Mac's program goes,** programs that are connected stay, and so does the compositor. Their windows are as if
  covered: nobody asks them to draw, no key and no pointer comes, and what they do besides goes on. The user may have quit it, so
  it is not asked for again because of them, but for the next program that connects. Then all windows are back, each
  with its whole picture. If no program is left, the compositor ends too.
- **A machine whose switch is turned off** loses its socket at once, and its programs their connection, which ends most of
  them. They are told why. With windows off as a whole it is so for all.
- **If the compositor ends by itself,** the programs in it end too, as they do on Linux with their desktop. The sockets are the
  agent's, so whoever starts next is asked for again, and a new compositor gets them all. One that ended within ten
  seconds may do so again: nobody is asked for during a second then, and twice as long each time, up to ten minutes. The log says
  it once.
- **It keeps the picture that the Mac has.** What a program says is new is drawn in tiles of 64 pixels and compared with that
  picture, and of each tile the rectangle that differs is sent. A program that redraws all of itself for one letter costs one
  letter.
- **What goes out next is chosen when there is room for it,** and nothing waits behind it. A picture that fits into one message
  goes by turns with the messages of larger ones.
- **A program may draw again** once its picture is sent, as long as less than two are on their way. One that nobody sees
  draws no further than that. One whose drawing changed nothing goes on at the rate of the screen.
- **Memory of a program is read as a file,** and never mapped: a program that shortens it while it is read ends itself
  and nothing else. So Smithay's part for that is not used, and there is no `unsafe` of ours. It is read only from memory
  (tmpfs, `memfd_create`, huge pages) and from the guest's ext4. Reading anything else could wait for ever: a folder that is
  the Mac's, files of `/proc`, and overlayfs too, which a container can lay over any of them.
- **It has little of its own.** It starts as root, and before it hears any program it is in an empty folder that is all
  there is, in a network of its own with nothing in it, and then a user of its own for good, with no capability and
  `no_new_privs`. The folder has the empty layout that the keyboard library asks for, and stays root's: it writes nowhere.
- **No program ends it for the others,** or keeps it from them. What a program says goes through a line of ours before the
  library has it (`line.rs`), 4 KB at a time and by turns with the others. The library would listen to one program for as long
  as that talks, would end for all if one asks for something without a name, and would keep open every file that a program
  sends. Who does the latter two is told so and thrown out.
- **A program has so much and no more:** 1024 surfaces, 512 pools of shared memory, 128 windows, and an eighth of the VM's
  memory for its pictures, counting what is kept of each window. All together have a quarter. Who wants more is thrown out,
  and of windows the one too many is closed. Of 1024 connections half can be one machine's, or the containers'; more wait.
- **What is not counted:** lists that a program makes longer and longer without a picture, as of regions, and several
  connections of one program, each of which has its own share. If all the room is taken by some, the next one is turned away
  who did nothing wrong. The agent holds all of the compositor to half of the VM's memory, where
  Linux ends it, and starts it again.
- **Every machine's programs are in one compositor.** They see nothing of each other, but for what is copied, which
  goes from one to another as between two programs of the user's.
- **Programs with an old keyboard interface,** as all of GTK 3, get the layout from us (`keys.rs`). The library would write
  a file for each of them, and has no place to.
- **Not in it yet:** input methods, pictures from a graphics processor, and scales that are no whole number.

Measured with real programs and a client that has no screen, on the cloud computer and without a VM between them, each with
900 x 600 points at two pixels a point, 44 letters typed one by one, middle and slowest:

| | From a key to its picture | Bytes for a letter | Nobody types |
|---|---|---|---|
| foot, a terminal | 1.5 ms, 2.1 ms | 661 | nothing |
| GNOME Text Editor (GTK 4) | 4.6 ms, 33 ms | 1,401 | 0.06 % of a processor |
| FeatherPad (Qt 6) | 7.5 ms, 162 ms | 816 | 0.03 % of a processor |

Most of that time is the program's own. The slowest ones are letters with which it drew more than the letter, such as its
title. The compositor had 23 MB of memory. A letter in one window while another one sent pictures of 2560 x 1440 pixels
that cannot be packed, one after the other, took 1.8 ms, and 13 ms at the worst.

Menus and the clipboard were tried in the guest's own image in QEMU, in an Alpine machine, on a client without a screen that says what
the Mac would: with Mousepad (GTK 3), foot, `wl-copy` and `wl-paste`. A menu, one that opened from it, and the one of the right
button had the right pictures and places, were turned over at the end of the screen, and closed by Escape, by a click in the same
window and in another program's, and when the keys went. Text with accents went from the Mac by the shortcut
and by the menu, to the Mac also from a program that ended, and between programs; 3 MB went, 17 MB did not. `wl-paste`
without the keys got nothing.

So were GNOME Text Editor (GTK 4) and QTerminal (Qt 6): their menus with one more in them, by the mouse and by the arrow keys, from one
menu of the bar to the next by moving the mouse alone, and their own Paste. QTerminal and Mousepad in two containers, one
of them without any capability, had the same, a click in one closed the menu of the other, and text went from one to the other. The image
for ARM was started in QEMU too, with Mousepad in an Alpine machine: menus, a menu in a menu, and text in both
directions. On the Intel Mac text went whole both ways, with accents and Japanese and 1.2 MB at once, also to a program that pastes and ends
its window in the same breath. macOS 15 did not ask before hideCore pasted. Newer ones may.

### 6. X11 programs

An X server for each machine whose programs ask for one, and between it and the compositor a small program that turns
X11 windows into Wayland ones: [Xwayland](https://wayland.freedesktop.org/docs/html/ch05.html) (MIT) with
[xwayland-satellite](https://github.com/Supreeeme/xwayland-satellite) (MPL-2.0). To the compositor the two are
one more Wayland program, which comes in by the machine's own socket. So X11 programs get what others get, under the
same limits, and the compositor knows no X11.

- **They are in the guest's own system,** not in the machine's. A machine needs nothing installed, and
  containers, which hardly ever have an X server, get the same. A distribution's Xwayland draws with Mesa,
  which brings LLVM: 251 MB on Alpine. Ours is built without 3D, without the X server's own network and without what is only
  for a screen of its own, and is static.
- **What it costs.** Xwayland, the satellite and `xkbcomp`, which Xwayland runs for each keyboard layout, are 6.9 MB for
  Intel and 6.2 MB for ARM, which adds 4.6 and 4.3 MB to the compressed system's 124 and 116 MB. While an X11
  program is open they have 8 MB of memory together with a small terminal, and 14 MB with an editor in the pixels of a Retina
  display. They use no processor time when nothing happens. Otherwise they do not run.
- **Only for a program that needs them.** The agent listens at the X11 socket itself. When somebody connects it starts the
  pair, and hands over the socket with whoever waits there. The first window is there 0.3 s later than a Wayland
  program's, and the next ones at once. Three seconds after the last X11 program the X server ends by itself.
  For that the satellite has to tell it not to wait for the satellite as well, which is the one thing we change in it
  (`guest/x11/xwayland-satellite.patch`).
- **If it cannot start,** whoever waits for it hears at once that there is no display, and the reason is in the guest's log.
- **When the Mac's program that shows the windows ends,** X11 programs that are there keep their server. The next one gets another
  server, because only then somebody is asked to show the windows again.
- **Where programs find it.** In a machine as `DISPLAY=:0`, in every session, with a link in `/tmp/.X11-unix`, where each X11
  library looks. If something else of the machine's has that place, it stays, and `DISPLAY` is not set. A program that
  knows both takes Wayland. The sockets lie in `/run/x11-sockets` of the VM and at `/run/hidecore/x11` in a machine, apart
  from those for Wayland, so that who is given the one has not been given the other. A container is given it by the user, as with 2:

  ```bash
  docker run -v /run/hidecore/x11:/tmp/.X11-unix -e DISPLAY=:0 IMAGE
  ```

**What X11 programs can do to each other.** An X server lets each of its programs see the windows of the others, read the
keys that go to them, and send them some. That is how X11 is and cannot be taken from it. So it matters who shares one:

- **A machine has its own.** Its X11 programs can do to each other what they can on any Linux computer, where they
  are the same user's anyway. They see nothing of another machine, of a container, of the Mac, nor of the Wayland
  programs in the same machine.
- **All containers that were given the socket share one.** A socket does not say which container connects, and
  containers are given it one by one, by hand. The guide has to say that they can read each other's keys, and that
  a container that is not to be trusted with that takes Wayland alone. That is what `/run/hidecore/windows` is: no way
  to X11 is in there.
- The keys come from the compositor, and only while one of that server's windows is the one in front. The clipboard's text too.

**How they are confined.** Both read what strangers send, and Xwayland is old C. They get nothing that a program in the machine
does not have already:

- Neither runs in the machine or sees it. They have namespaces of their own for files, network, processes and the rest: the guest's system,
  which is public and only to be read, and an empty folder of 4 MB for the X server's files. No device, no `/proc`, no
  folder of the user's, and nothing under `/run`.
- They are a user whom nobody else is, without any capability and with no way to get one. A filter of system calls
  like that of [ADR 0044](0044-a-volume-is-copied-by-the-guest-s-own-tar.md)'s `tar` refuses them mounts, namespaces and other
  processes, and sockets of the kind that leads out of the VM.
- They are given two sockets, the X11 one of that machine and one that is connected to the compositor as that machine. Whoever takes over
  the X server can do as much as any Wayland program of that machine.
- A quarter of the guest's memory at the most for each machine, and 64 processes. If the kernel ends one for that, only that machine's X11
  programs end.

**What X11 programs do not get:** 3D, `MIT-SHM` (the server has no memory in common with a machine; programs send their
pictures over the socket, as they do over a network), and the X server's own network. Programs draw in the Mac's
pixels: those that go by the desktop's scale (GTK, Qt, Electron) have the right size on a Retina display, and very old
ones, such as `xterm` with its default font, are half as large. That is so on every Linux desktop with such a
display.

What was not chosen:

- **The compositor as the X server's window manager,** for which Smithay has code. It asks the X server and waits for
  the answers, in the compositor's one loop. An X11 program may take the server for itself for as long as it likes, and
  then the windows of all machines would stand still.
- **One X server for all.** 8 MB less for each further machine, and the programs of one machine could read the keys of another.
- **Xwayland from the machine's distribution.** Mesa as above, something to install in each machine, a
  different version in each, and nothing for containers.
- **A translation of our own.** Focus, menus without a parent, the clipboard's protocols and drag and drop, for 25 years of
  programs that each expect something else.

On Linux it can be the same pair in front of the desktop's own socket. That is not built. On Windows WSL has its own.

### 7. Drawing

- On Linux a machine or a container gets the graphics processor with `/dev/dri`, as an option of its own.
- On macOS programs draw on the processor. Virtualization.framework has a graphics device for Linux, a screen of
  the VM's, and offers no drawing in 3D through it as far as we know. So editors, browsers and tools are for
  this, and games and films are not. The guide says it.

## Alternatives considered

- **The Mac's side as the compositor,** with Wayland itself sent over, as `waypipe` does between two Linux
  computers. Then nothing of ours is in the VM. But a compositor on macOS has all of Wayland to answer for, from
  menus to drag and drop, each request of a program waits for the way over, and X11 would need a second one.
- **A screen of the VM's in one window,** with the framework's own graphics device. Little to write, and what 1
  rules out.
- **RDP or VNC,** with a server in the machine and the user's own client. RDP can do single windows, and WSL does
  it so. It is a large protocol for what a dozen messages do, and nothing for a client on macOS that could be put
  into the app is known to us.
- **An X server on the Mac** (XQuartz). Another program to install, with X11's rights to everything, blurry on
  Retina displays, and nothing for programs that speak only Wayland.
- **The user's socket for all, on Linux.** One line, and what most instructions for Docker say. Under sway and
  its like it gives each container the screen and the keyboard.
- **Believing what programs say they redrew.** The editor's 200 MB a second say no.

## Consequences

- On Linux it is little to write, on Windows as well, and nothing to draw. On macOS it is a compositor, a
  protocol and a Mac program.
- The guest's system grows by the compositor, by 1 % of its compressed size at first, and nothing runs until a program
  opens a window.
- A program in a machine can show a window that looks like another program's. Its title says which machine it is
  from.
- Sound is not in here. It needs a decision of its own, since a sound server's socket gives the microphone too.

## Open

1. **The time from a key to the letter,** on both Macs. The way over is wide enough on the Intel one: a whole Retina
   window takes 10 ms and a letter's tile 2 ms, there and back
   ([the trial](https://github.com/youhide/hideCore/blob/archive/whole-computers/docs/spikes/linux-windows.md#the-way-to-a-mac)). What drawing and showing add is still open.
   The Mac's program alone, with a compositor that is none in the same process and other work on the Intel Mac: a
   Retina window of 500×300 points full of text is drawn anew 60 times a second, as often as the screen. One of
   1632×997 points is 30 times if it is one color, and 10 times if all of it is text that moves, as in a page that is
   scrolled. Most of that is LZ4, on one thread at each side.
2. **A window on the Windows desktop.** WSL's sockets do work from inside of our box, from a container and from a
   machine, against a second copy of WSL's compositor
   ([the trial](https://github.com/youhide/hideCore/blob/archive/whole-computers/docs/spikes/linux-windows.md#on-windows-as-far-as-it-went)). WSL's own answered nobody on that PC, with
   hideCore or without. So nobody has seen a window yet, nor tried keys, the mouse or the clipboard. That takes one
   PC on which WSL's windows work, and Windows waits for it.
3. **Icons in the Dock.** At first all windows are one program's, hideCore's. One icon for each Linux program needs
   an app bundle for each.
4. **Desktop files:** whether programs of a machine can be found in the computer's own menu or Spotlight.

## In which order

1. Linux, Wayland: the listener, the switch of a machine, the place for containers.
2. Windows, once the rest of 2 above was tried.
3. X11 programs on Linux.
4. macOS: the way over alone was measured on the Intel Mac, and the program that shows the windows, `hidecore-screen`,
   is there. `cargo run --release -p hidecore-screen --example try` tries it on a Mac without a compositor, with
   simulated keys and clicks. The compositor is there as well, the agent starts it, and the daemon starts the Mac's
   program. A terminal in an Alpine machine and one in a container, also as a user without any capability, had their windows
   on a client without a screen, from the guest's own image in QEMU. Menus and text on the clipboard are there, and
   X11 programs, tried in the same way.

   Then came the first windows on a Mac, the Intel one with macOS 15: `foot`, `xterm` and Mousepad from an Alpine machine, and `foot`
   and `xterm` from containers. A window is there about half a second after the command. The program is in the Dock and has the menu bar
   while a window is open, and what was in front comes back afterwards. A machine with an open window stays awake. The Mac's program
   takes 27 to 43 MB and no processor time while nothing moves. Copying and pasting works with Wayland and X11 programs.

   Then typing, shortcuts, menus with the mouse, the wheel and resizing were tried there in Mousepad, GNOME's text editor,
   GTK 4's gallery of controls and Kate, with simulated events (`cargo build -p hidecore-screen --example drive`). A key
   that changes others counts now also from a program that does not say whether it is the left or the right one. Programs
   with GTK 4 draw by themselves where there is no graphics processor: `GSK_RENDERER=cairo`, unless the user's profile says otherwise.

   Not tried yet: a hand on the keyboard and the mouse, two displays, and Apple silicon.
   It has its switch in Settings, which starts the engine again, and off is the default. The guide's text comes with the
   release that has it.
