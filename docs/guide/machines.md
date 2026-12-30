# Linux machines

A Linux machine is a whole system with its own services, packages and users, for when a container is not
enough. All of them share hideCore's one engine with Docker, so a second one costs little.

![Two machines, and the choices for one of them](../../site/assets/machines.webp)

## Make one

In the app, under **Machines**, press **+**. Or:

```bash
hidecore machine create ubuntu
```

There are Ubuntu 26.04 and 24.04, Debian 13 and 12, Fedora 45 and 44, Arch Linux, and Alpine 3.25 and
3.24. With a name of your own, say which:

```bash
hidecore machine create work --distro debian:12
```

A name has small letters, digits and dashes. The first time, the system comes from the internet, which
takes a while.

On Linux, machines were tried on Ubuntu 26.04 and 22.04, Debian 13 and 12, and Fedora 45 in virtual
machines, and on no real computer yet. The oldest kernel among those was Linux 5.15. If something is wrong there, [tell us](https://github.com/youhide/hideCore/issues).

### The first one on Linux

It asks for your password, once. Machines have user IDs of their own, and only root can set some aside for
you, in `/etc/subuid` and `/etc/subgid`. Then hideCore starts again, **which stops the containers that
run**. No later machine asks for this, nor does an update.

Leave both lines in those files as long as you have containers or machines in hideCore: the files in them
belong to these IDs. hideCore does not start without them, and says how to put them back.

If hideCore cannot ask, as over `ssh` to a server, it shows the command to run as root. After it:

```bash
hidecore machine allow
```

## Open a shell

```bash
hidecore shell ubuntu
```

Or press its shell button in the app. It opens in the folder you are in, if the machine sees it. To run
one program there:

```bash
hidecore shell ubuntu make test
```

You have the same user name as on your computer, a home of your own in the machine, and `sudo` without a
password. On Linux that home is `/home/NAME.machine`, since your computer's `/home/NAME` may be there too.

For a shell as the machine's `root`, also where there is no `sudo`:

```bash
hidecore shell --root ubuntu
```

## Look at its files

Open a machine in the app and press **Files**, which the menu under the right button has too. It
works whether the machine runs or not, as long as hideCore is awake. It is only to look: to take something out,
press **Save a Copy…**.

Your computer's folders that it sees show empty there, since they are not in the machine. **Open Shared
Folder**, in the same menu, opens those here.

## Use ssh, scp and git

Once, let `ssh` know the machines. This adds one line at the top of `~/.ssh/config`, after asking:

```bash
hidecore ssh setup
```

From then on:

```bash
ssh ubuntu.hidecore
```

In the app, **Copy ssh Command** in a machine's menu has that ready to paste, and so has the button beside it in
the machine's details. The first time it asks whether to
add the line.

There is no port to open and no key to make. `scp`, `git` and other programs that use `ssh` reach it by the
same name. It starts the machine if it sleeps.

## Work in it with your editor

After `hidecore ssh setup`, an editor on your computer can open a folder in a machine and run its terminal, tools and
extensions there:

- **Zed:** `zed ssh://ubuntu.hidecore/~/project`, or its **Remote Projects** window. It works in every machine.
- **VSCodium,** with the extension Open Remote - SSH: **Connect to Host…** in the command palette, then `ubuntu.hidecore`. It works in every
  machine.
- **VS Code,** with the extension Remote - SSH: the same, but its makers support no Alpine there.
- **JetBrains' IDEs** and their Toolbox: a new SSH connection to `ubuntu.hidecore`, with **OpenSSH** as what connects where
  you can choose. Not in Alpine.

We have tried Zed and VSCodium on Ubuntu, Fedora, Arch and Alpine, from Linux. We have not tried VS Code and JetBrains' IDEs yet:
[tell us](https://github.com/youhide/hideCore/issues) how it goes.

The first time, the editor puts a part of itself into the machine, 100 to 300 MB. For its view of your changes,
install `git` in the machine too.

- **It does not connect, or waits without end.** Something in the machine's `~/.bashrc` may print text, which gets among what the
  editor reads. Move it below the lines that end the file for other than typing, or delete it. `ssh ubuntu.hidecore true` should
  print nothing.
- **In an Alpine machine made with hideCore 0.8 or older,** VSCodium needs `sudo apk add libstdc++` first.
- **The machine stays awake after you closed the editor.** Its part in the machine may wait for the editor to come back:
  minutes after you quit it, and hours after it crashed or the connection was lost. `hidecore machine stop ubuntu` ends
  that.
- **It says that it cannot watch all files,** on Linux. There your computer's own limit counts. To raise it, on your
  computer:

  ```bash
  echo fs.inotify.max_user_watches=524288 | sudo tee /etc/sysctl.d/60-watches.conf && sudo sysctl --system
  ```

## Choose which folders it sees

A machine sees your home, and on a Mac `/Volumes`, at the same paths, and may write there. On Windows it sees your
user folder, and `C:\Users\you` is `/mnt/c/Users/you` in it.

**A program in it can then change what runs on your computer**, such as your shell's settings. On Linux the
user of such a machine is you: what breaks out of it can do what you can. For code you do not trust, give
it nothing:

```bash
hidecore machine create lab --distro alpine --no-share --no-ports
```

Or only some folders, with `:ro` for those it may only read:

```bash
hidecore machine create build --share ~/Git/shop --share ~/Documents:ro
```

On Windows a program in a machine that reads many files works faster with those in the machine's own home, and there it
also hears each change. In a folder of Windows it hears only what changes at the top of the one it watches.

Later, change it in the app beside the machine, or:

```bash
hidecore machine set build shares ~/Git/shop:ro
```

It applies when the machine starts next. The folders for all machines without a list of their own are in
Settings, **Linux machines**.

A machine is as separate as a container is, and not as a computer of its own.

## Reach what runs in it

A server in a machine answers on your computer's `localhost`, on the same port, unless something else has
that port. Its pages also have a name: `http://ubuntu.hidecore.localhost`. In the app, **Open in the Browser** in
the machine's menu has them.

On Windows, `ping` of the internet gets no answer from a machine. Everything over TCP and UDP works: to see whether it is
online, use `curl` or `wget`.

To keep its ports in:

```bash
hidecore machine set ubuntu ports off
```

## Open a window from it

On Linux and on a Mac, a program in a machine opens its windows on your desktop, among your own. On a Mac turn that
on first: in Settings, **Linux machines**, **Linux programs open windows here**, and then **Apply**, which starts hideCore again.

```bash
hidecore shell ubuntu
sudo apt install -y gnome-text-editor
gnome-text-editor
```

A new machine may do so, and one made with `--no-share` or before hideCore could do this may not. Change
it beside the machine in the app, or:

```bash
hidecore machine set ubuntu windows on
```

A shell that was open before does not know: open a new one. Turned off, no window that is open closes on Linux. On a
Mac those of that machine do, and most of their programs end.

Such a program can open windows, and read the clipboard while one of them has the focus. It sees neither your screen
nor what you type elsewhere. There is no sound.

### On Linux

Your desktop has to run on Wayland, and be GNOME, or one that can keep a program
to its windows, as KDE and sway do. On another one there are no windows, unless you allow it in
Settings, **Linux machines**, which says what that gives away.

Programs that know only X11 open none yet.

### On a Mac

- The windows are in the Dock and the menu bar as **Linux Programs**, which is there while one is open.
- ⌘ is Ctrl for them, so ⌘C and ⌘V copy and paste as everywhere. Text goes both ways, up to 16 MB. Pictures and files
  do not.
- Programs that know only X11 open windows too. Those of one machine can see each other's windows and read each other's
  keys, as on any Linux computer. They see nothing of another machine or of your Mac.
- Programs draw without the graphics processor: editors, browsers and tools are for this, and games and films are not.
  hideCore has GTK 4 programs draw in the way that is fastest then, with `GSK_RENDERER=cairo`. For another, set that
  variable in your profile in the machine.
- While a window is open, the machine stays awake, and so does hideCore.

This was tried on an Intel Mac, and not yet on one with Apple silicon. If something is wrong there,
[tell us](https://github.com/youhide/hideCore/issues).

## When it sleeps

A machine that nobody uses for five minutes goes to sleep, and the next shell, `ssh` or editor wakes it. It is in
use while a shell is open, something you started there still runs, or it listens on a port. A page of its
name does not wake it.

For what works without any of that, such as `cron`:

```bash
hidecore machine set ubuntu keep-running on
```

It then starts with hideCore and keeps the engine up.

`hidecore machine stop ubuntu` turns it off. `hidecore machine list` says how each one is and who uses it.

## Run virtual machines in it

For Android's emulator, QEMU, Firecracker and other programs that need `/dev/kvm`. A machine has no such device until you
turn it on, on the machine's page under **Virtual machines**, or:

```bash
hidecore machine set ubuntu virtual-machines on
```

It counts when the machine starts next. `--virtual-machines` does the same for a new one.

Your computer has to allow it:

- **Linux:** the processor has to support it, and `/dev/kvm` has to be open to every user, as it is on Fedora. On Debian it is
  for a group only: hideCore then shows the commands with which an administrator changes that. They open it to every
  user of the computer.
- **Windows:** Windows 11, and a processor that supports it.
- **Mac:** not yet.

## Give it a board or a serial adapter

On a Mac, on the machine's page under **Serial ports**. [Boards and serial adapters](devices.md#use-it-in-a-linux-machine) has the
rest.

## Run a command on your computer from a machine

Off, until you allow it for one machine:

```bash
hidecore machine set ubuntu commands on
```

Then, in the machine, on a Mac:

```bash
mac open report.pdf
```

And on Linux:

```bash
host-exec xdg-open report.pdf
```

And on Windows, where a program is found as in your own terminal, and nothing after it is PowerShell alone:

```bash
host-exec notepad.exe notes.txt
```

Paths among the words stay as you write them: a program of Windows does not know `/mnt/c`. It starts in the same folder,
if that is one of yours. While hideCore runs as administrator, no machine can run anything.

A program in it that can run commands on your computer can do all that you can. So can a container started with
`--privileged`, while one machine is allowed.

Web addresses open in your computer's browser from any machine, with `xdg-open`. That is how command-line tools
sign in.

## Keep it as it is now, and go back

Before an upgrade, or anything else you may regret:

```bash
hidecore machine snapshot ubuntu before-upgrade
```

And if it went wrong:

```bash
hidecore machine back ubuntu before-upgrade
```

Everything that changed in the machine since then is gone, so it asks first. With `--keep` the machine as it
is now becomes one more snapshot. In the app, both are in the machine's pane, under **Snapshots**, and
**Take a Snapshot…** is in its menu too.

- **What is in it:** all of the machine's own files. Your computer's folders that it sees are not: going back
  leaves them as they are.
- **How long it takes** depends on the disk that hideCore's data is on. On a Mac, and on Linux with Btrfs or XFS, the files
  are cloned: a machine that runs stands still for that, some seconds if it has very many files, and a snapshot takes little space. On
  Windows, and on Linux with ext4, they are copied. That takes the space of the machine once more, and it has to be off
  meanwhile: hideCore says how much it is, and asks before it shuts the machine down. It starts it again after.
- **The first one of an older machine on a Mac:** machines made before hideCore had a disk that clones move to it when you
  first take a snapshot of them, or duplicate them. All their files are copied, this once, with the machine off. hideCore
  says how much that is, and asks before.
- **A machine that ran while it was cloned** is, in the snapshot, as if the power had gone at that moment. Databases
  come back from that. The surest snapshot is of a machine that is off.
- **A database in the machine becomes slower after a snapshot,** where files are cloned. PostgreSQL wrote about half as
  much in the same time on an Intel Mac, and that stays so when you delete the snapshot. Its files have to be written
  anew: dump and restore the database, run `VACUUM FULL` in PostgreSQL, or stop the database, copy its folder and put the
  copy in its place. The next snapshot begins it again. A machine that never had one loses nothing.
- **It is no backup.** It is on the same disk as the machine, and goes when you delete the machine.

`hidecore machine snapshots ubuntu` lists them, and `hidecore machine forget ubuntu before-upgrade` deletes one.

## Make a second one of it

```bash
hidecore machine copy ubuntu second
```

With `--from before-upgrade` it has the files of that snapshot. In the app it is **Duplicate…** in the
machine's menu, or **New Machine…** beside a snapshot.

The second one has a name, an address, a machine ID and SSH host keys of its own, and sees the same folders of your
computer. It may not run commands there until you allow it. What hideCore cannot know is the same in both:
your SSH keys and tokens in it, a VPN's identity, the name of a member of a cluster.

## A whole computer with hideOS

On an Intel Mac, hideCore can also run [hideOS](https://youhide.github.io/hideOS/) with its desktop, in a window. Unlike
the machines above it shares nothing with Docker: it has a kernel, a disk and memory of its own.

In **New Machine** choose **hideOS**. Or:

```bash
hidecore machine create desk --distro hideos
```

Its installer comes from the internet, some gigabytes, and does its work without questions. The first start asks for the
language, the keyboard and an account, as on a new computer.

- **Its memory is taken from your Mac while it runs:** 4 GB, unless you choose another size. Its disk can take up to 64 GB.
- **Closing its window leaves it on.** **Open Its Screen** brings it back, and so does `hidecore machine show desk`.
- **`hidecore machine stop desk` turns it off** as its power button would, and it may ask something on its screen first. If it
  stays on, **Cut the Power…** ends it at once, and what is not saved is lost.
- **Not there yet:** your Mac's folders, the clipboard and snapshots. Without 3D, video and games are slow.

It is not there on a Mac with Apple silicon, on Linux or on Windows.

## Delete it

```bash
hidecore machine delete ubuntu
```

Everything in it goes: its programs, its settings, its own home and its snapshots. Your computer's folders stay.
