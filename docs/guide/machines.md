# Linux machines

A Linux machine is a whole system with its own services, packages and users, for when a container is not
enough. It shares hideCore's virtual machine with Docker, so a second one costs little.

Machines are for macOS in this version. On Linux there are none yet.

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
password.

## Use ssh, scp and git

Once, let `ssh` know the machines. This adds one line at the top of `~/.ssh/config`, after asking:

```bash
hidecore ssh setup
```

From then on:

```bash
ssh ubuntu.hidecore
```

There is no port to open and no key to make. `scp`, `git` and other programs that use `ssh` reach it by the
same name. It starts the machine if it sleeps.

## Choose which folders it sees

A machine sees your home and `/Volumes`, at the same paths, and may write there.

**A program in it can then change what runs on your Mac**, such as your shell's settings. For code you do
not trust, give it nothing:

```bash
hidecore machine create lab --distro alpine --no-share --no-ports
```

Or only some folders, with `:ro` for those it may only read:

```bash
hidecore machine create build --share ~/Git/shop --share ~/Documents:ro
```

Later, change it in the app beside the machine, or:

```bash
hidecore machine set build shares ~/Git/shop:ro
```

It applies when the machine starts next. The folders for all machines without a list of their own are in
Settings, **Linux machines**.

A machine is as separate as a container is, and not as a computer of its own.

## Reach what runs in it

A server in a machine answers on your computer's `localhost`, on the same port, unless something else has
that port. Its pages also have a name: `http://ubuntu.hidecore.localhost`.

To keep its ports in:

```bash
hidecore machine set ubuntu ports off
```

## When it sleeps

A machine that nobody uses for five minutes goes to sleep, and the next shell or `ssh` wakes it. It is in
use while a shell is open, something you started there still runs, or it listens on a port. A page of its
name does not wake it.

For what works without any of that, such as `cron`:

```bash
hidecore machine set ubuntu keep-running on
```

It then starts with hideCore and keeps the virtual machine up.

`hidecore machine stop ubuntu` turns it off. `hidecore machine list` says how each one is and who uses it.

## Run a command on your Mac from a machine

Off, until you allow it for one machine:

```bash
hidecore machine set ubuntu mac-commands on
```

Then, in the machine:

```bash
mac open report.pdf
```

A program in it that can run commands on your Mac can do all that you can. So can a container started with
`--privileged`, while one machine is allowed.

Web addresses open in your Mac's browser from any machine, with `xdg-open`. That is how command-line tools
sign in.

## Delete it

```bash
hidecore machine delete ubuntu
```

Everything in it goes: its programs, its settings and its own home. Your computer's folders stay.
