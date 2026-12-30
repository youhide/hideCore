# M6 spike: editors in a Linux machine, over ssh

What an editor on the computer needs of a machine, for [ADR 0023](../adr/0023-linux-machines.md), section 6.

- **Date:** 2026-12-30
- **Where hideCore ran:** Debian 13 in QEMU without KVM, with the 6.12 kernel, as a user. **Everything is many times
  slower there than on a computer**, so the times below only compare with each other.
- **Machines:** Ubuntu 26.04, Fedora 45, Arch Linux and Alpine 3.25, each with one shared folder.
- **The editors** ran on another Linux computer without a graphics card, on a screen in memory. Their `~/.ssh/config`
  had the one `Include` line, with the file that hideCore writes. `hidecore ssh-proxy` in it went through one more
  `ssh`, to the computer with hideCore.
- **Scripts:** [`editors/`](editors/).

## What was tried, and what was not

| | Ubuntu | Fedora | Arch | Alpine |
|---|---|---|---|---|
| Zed 1.33 | works | works | works | works |
| VSCodium 1.143, with Open Remote - SSH 0.6.2 | works | works | works | failed, works now |
| VS Code | not tried | not tried | not tried | not tried |
| JetBrains' IDEs | not tried | not tried | not tried | cannot work |

"Works" is: the editor's own server came into the machine and started, the folder showed, a command typed into the
editor's terminal ran in the machine, and a file made there from outside showed within 5 s.

- **VS Code:** the server that Microsoft builds asks for its license to be accepted, so it was not started.
  VSCodium is the same source without that. Its ssh extension is another one, with an ssh library of its own.
  Microsoft's runs the system's `ssh`, and its documentation says that it does not support Alpine as the other end.
- **JetBrains' IDEs** ask for a license as soon as they connect, so none was started. By their documentation (2026.3):
  the IDE in the machine needs glibc 2.28, which leaves out Alpine; they need forwarding of TCP, which is on; and they read
  `~/.ssh/config` through `ssh -G`, or connect with the system's `ssh` if told to. `ssh -G ubuntu.hidecore` gives the
  user, the key, the known hosts and the `ProxyCommand` through our `Include`. Their older parser of their own is
  not said to know `Include`.

No editor ran on a Mac or on Windows. On an Intel Mac, macOS's own `ssh` had 40 sessions at once in one connection to a
new Alpine machine, and that machine had `libstdc++`. Two things are different there: the connection goes through vsock, and changes in
shared folders come from the Mac as events.

## What was wrong

- **Sessions in one connection.** OpenSSH's server allows ten. An editor has one for each terminal and task. OpenSSH's
  client then quietly makes another connection. The library in VSCodium's extension does not: of 40 sessions, 30
  failed with `Channel open failure`. The limit for machines is 1000 now, and 40 of 40 answered.
- **Alpine had no `libstdc++`,** which the server of VS Code's family is linked to. It said so only in a log in the
  machine. Alpine has it from the start now, and a new machine worked at once.
- **Fedora had no `scp` and `ssh`,** so `scp -O` to it failed, and `git` over ssh from it would have.
- **File watching in the VM.** The kernel sets how many files one user may watch by the VM's memory, and all containers
  and machines count together. An editor on a large project needs more: VS Code's documentation wants 524,288. Read from the VM's
  kernel in QEMU:

  | Memory of the VM | Watches | Instances |
  |---|---|---|
  | 2 GB | 16,323 | 128 |
  | 4 GB | 32,281 | 128 |
  | 8 GB | 65,264 | 128 |
  | with this change | 524,288 | 1,024 |

  A small program in the agent's place wrote the last row. The agent does it in the same way, and on an Intel Mac a
  container read these two numbers.

  On Linux and in WSL the kernel is the computer's, and hideCore changes nothing there: Debian 13 with 5 GB allowed 38,526.

Machines that exist keep the programs they have. The limit of sessions is for them too.

## What else editors do

On all four machines, with OpenSSH's client: a command's exit status, its input, output and errors apart, a terminal,
`scp`, `scp -O`, `sftp`, 24 sessions in one connection, a program left in the background. Forwarded, 5 MB there and
back: a port, a Unix socket, SOCKS, 60 connections to a port at once, and a port and a socket the other way.

VSCodium saw a server that was started in its terminal on `127.0.0.1` in the machine, forwarded its port, and it
answered on the editor's computer. In the shared folder it showed a file and a folder made on the host, then the
file deleted and the folder renamed.

## Sleep

With `idle.after` at one minute, and without `keep-running`:

| | |
|---|---|
| Connecting an editor to a machine that is off or asleep | wakes it |
| Zed open and untouched, for 4 min | stays awake |
| VSCodium open and untouched, for 5 min | stays awake |
| An `ssh` connection without any traffic, for 11 min | stays awake, and answers at once |
| Zed quit | its server ends, asleep after 66 s |
| VSCodium quit | its server waits 5 min for it to come back, asleep after 6 min |
| VSCodium killed | its server and the machine were still up after 13 min. By its own help it waits 3 hours |

## A shell that prints at login

With an `echo` at the top of `~/.bashrc` on Ubuntu, `sftp` and `scp` fail (`Received message too long`), Zed waits at
"Starting proxy…" without end, and VSCodium takes the machine for a Windows computer. Any ssh server does that, so
nothing was changed: what prints belongs below the line that ends the file for shells that nobody types into. Alpine's
shell reads no such file for a command.

## What they take

| | On the machine's disk | Memory, with a small folder and one terminal |
|---|---|---|
| Zed | 122 MB | 85–110 MB |
| VSCodium | 285 MB | 380–620 MB |
