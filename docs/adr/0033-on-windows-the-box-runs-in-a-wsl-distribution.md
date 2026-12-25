# 0033. On Windows the box runs in a WSL distribution of our own

- **Status:** Accepted
- **Date:** 2026-12-23

## Context

M8 brings hideCore to Windows. A Linux kernel is there for whoever has WSL2, which
runs all of a user's distributions in one VM that Microsoft builds, starts and
updates. This ADR says how our engine would live in it: how it gets there and is
updated, how Docker reaches it, and what of ports, folders and memory is ours to do.

It was written before there was a Windows computer in this work, and then built and tried on one. What
follows is marked: **[R1]** was read in the source that the list at the end gives
under that number, on 2026-12-23. **[seen]** was seen on that computer. **(assumed)** is what we expect and nobody has seen.
The code of WSL was read on its main branch, so a released version may differ.

**Seen since,** once, on 2026-12-23, on Windows Server 2025 (build 26100, a hosted runner whose
user is an administrator), with WSL 3.0.5.0 and its kernel 6.18.58.1. An Alpine of 3 MB
was imported with `--version 2` in 4 s, and its first command answered 3.6 s after it was asked. In it:

- `/sys/fs/cgroup` is version 2 with `cpuset cpu io memory hugetlb pids rdma`, and `/dev/vsock` is there.
  `/dev/kvm` is not.
- Drives are mounted over 9p (`cache=0x5`), with all files of user 0, and by themselves unless
  `/etc/wsl.conf` says otherwise.
- `wsl --list` ends with an error if there is no distribution. Where WSL is not installed, on Windows 11 on Arm,
  `wsl --status` ended with 50 and `wsl --version` with 1: that is how `hidecore-wsl` tells it from
  an old WSL, since the words are in the user's language.

**And then on the owner's computer,** the same day: Windows 11 Pro 26H2 (build 26300), WSL 3.0.5.0,
kernel 6.18.58.1, `networkingMode=mirrored`, an ordinary user, and beside an Ubuntu with a Docker that ran all the
while. There the engine answers 2.6 s after a start, its first use included, and these work **[seen]**: `hello-world`,
builds, Compose, `--restart always` after a stop, folders both ways, and ports on `127.0.0.1` and `::1` that the computer's own address refuses.

What was read, and matters most:

- Distributions have mount, PID and host name namespaces of their own, and no other:
  **the network is one for all** [R1, R2]. A second `dockerd` in it would meet the
  first one's `docker0`, `iptables` rules and ports, if the user has Docker in Ubuntu.
- A distribution ends 15 s after the last program that Windows started in it, and the
  VM 60 s after the last distribution. Both times are the user's settings [R3, R4].
- Those settings, the VM's memory and processors, and how its network works are in one
  file for all distributions, `.wslconfig` in the user's folder [R3].
- A distribution has a cgroup namespace of its own **[seen]**: its root is a `domain` of which it may
  hand controllers on, where none are at first, and nothing of Ubuntu's shows in it.
- Only the system and the user who runs the VM may connect to a socket in it from
  Windows (`AF_HYPERV`, vsock on the Linux side) [R5]. A program in the VM can say what
  the VM's ID is, `wslinfo --vm-id` [R6].
- Microsoft's kernel, 6.18 now, has what Docker needs: overlayfs, the old `iptables`,
  cgroups with their freezer, user namespaces, `tun`, `binfmt_misc` [R7]. It does not
  have our patches (ADR 0015, ADR 0024).

## Decision

**hideCore imports a small distribution of its own, called `hidecore`, and runs in it
the box that it runs on Linux ([ADR 0028](0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md)).
The daemon, the app and the command line are Windows programs.**

### 1. The box, not the agent as the first process

WSL starts its own `init` in every distribution, mounts what it wants and shares the
network. Our agent takes for granted that the world is its own. On Linux that was
solved by the box, and here the same launcher makes the same namespaces, the network
among them, with `pasta` to the outside.

**Nothing in the box is root outside of it.** Root of the distribution is root of the VM, which
the user's other distributions share. A box started by it, as first planned, had two holes,
both found on the owner's computer from a container with `--privileged` **[seen]**:

1. **Settings of the VM's kernel** could be written: `core_pattern` and `modprobe`, which name a program that
   the kernel runs as root, and `sysrq-trigger` and `power/state`, which stop the VM.
2. **WSL's server of the drives** answers on vsock, at CID 2, and namespaces do not separate vsock. A container
   could connect to it, and we take it that this leads to every drive of the user, whatever is shared.

So the launcher does as root only what takes root: it makes the cgroup, hands it on and mounts the shared
folders. Then it starts the box for an ordinary user, 2000000000, and becomes that user itself. From
there it is ADR 0028 as it stands, but for the `newuidmap` that root does not need: the launcher writes the IDs, 65,536 and as many
as 64 machines take, all of them nobody's in another distribution. Nobody is asked for a password (ADR 0031). And
before the agent starts, a seccomp filter refuses it and all that it starts every socket of vsock:

| The way | What the filter does |
|---|---|
| `socket`, `socketpair` | refuses the family, by the 32 bits of it that the kernel looks at |
| 32-bit `socketcall` | refuses its calls that make sockets, since a filter cannot see their arguments. C libraries have used `socket` for years |
| `io_uring`, which makes sockets without a call | cannot be set up. Programs take their other way, as Docker's own filter has them do. Only a container without that filter could notice, or a machine |
| the numbers of x32 | refused |
| a socket that was open before | there is none: the box gets a pipe for its errors and nothing else of the launcher's |

The launcher also gives the box a `/dev/kvm`, if the VM has one: a device that it makes on the distribution's
disk, for the box's owner, and puts over the one in `/dev` in its own mounts. Changing the owner of that one would
change it in all of the user's distributions, which have one `/dev` between them **[seen]**.

The launcher, outside, carries the agent's traffic. `hidecore-guest vsock-ways` tries each way: all are refused
**[seen]**, and so are the settings, a disk's mount, and Ubuntu's processes, mounts and sockets. `binfmt_misc` is
registered in the box's own namespace, and the VM's list does not change.

*Considered:*

- **`dockerd` straight in the distribution.** Fewer layers and a faster network. It
  meets the user's own Docker in the shared network, and a third way to start the agent
  would have to be written.
- **The agent as the VM's kernel starts it, in a VM of our own** (Hyper-V's host compute
  API). It would be the Mac's design: our kernel, our patches, our memory. Making such a
  VM is for administrators and the Hyper-V group (assumed), Windows Home may lack parts
  of it (assumed), and we would maintain a kernel for a third platform.
- **WSL's containers** (`wslc.exe` and its API, from WSL 2.9.3) [R8]. Microsoft's own
  engine, in a VM apart from the distributions. Its API runs containers and is not
  Docker's, so Compose and all other tools would not find what they need, and an API in
  preview for C++ and one for C# are what there is. Worth reading again: a session of it
  that could run our image as one container would have a VM of its own.

### 2. Importing and updating

- **What we ship:** the base image and agent of the Linux packages, and a distribution of
  3 MB with nothing but the launcher and WSL's two settings files: no drives mounted by
  themselves, no Windows programs started from it, no systemd [R3]. There is no shell in it, and WSL needs none **[seen]**.
  It needs `/bin/mount`: WSL's `mount.drvfs` connects to the server of the drives and leaves the rest to that program
  [R25]. The launcher is it, too, for the one call that WSL makes, and puts itself there at each start.
- **Importing:** `wsl --import hidecore FOLDER FILE --version 2` [R9], with the folder in
  `%LOCALAPPDATA%\hideCore\wsl`. It needs no administrator (assumed). WSL gives
  every distribution an entry in the Start menu and a profile in Windows Terminal, also one
  imported this way, unless its `/etc/wsl-distribution.conf` turns both off [R10]: ours does
  **[seen]**. It is never made the default.
- **It is the data disk.** Importing makes an ext4 disk that grows, up to 1 TB [R11]. Images,
  volumes and machines live there, as in `~/.hidecore/data` on Linux.
- **Updating** never imports again, since removing a distribution deletes its disk. As on
  Linux, the packed base system lies beside the program on Windows; the launcher unpacks
  it into a folder named by its size and time and deletes the old one. What is in the
  distribution itself only does this and hands over to the launcher in that folder, so
  that it hardly ever changes.
  The daemon compares versions at each start and refuses what a newer one wrote (ADR 0022).
- **No display server:** WSL starts one, Weston, beside each distribution. Nothing of ours has a window, so
  `guiApplications = false` in our `/etc/wsl.conf` leaves it out, for our distribution alone **[seen]**. On the owner's
  computer Weston of WSL 3.0.5 ended with a segmentation fault every 102 s once the computer had slept, in Ubuntu two days
  before hideCore was there and then in ours too, and WSL kept a dump of 100 MB each time (the last ten) **[seen]**.
  A distribution that is there already gets the settings of its version from the launcher, and WSL reads
  them at its next start.
- **Name taken:** a distribution called `hidecore` that is not ours (its folder is
  another) is left alone, and hideCore says so.
- **Removing hideCore** stops it and keeps the distribution. `hidecore delete` is what
  unregisters it, with its disk.

*Considered:* a read-only system disk and a second one for data, as on the Mac. Attaching
a disk to WSL by hand (`wsl --mount`) is for administrators [R24].

### 3. How the daemon keeps and reaches it

- **Starting and keeping it up:** `hidecored.exe` runs
  `wsl.exe -d hidecore -u root --exec /hidecore-launch …` without a window and holds it.
  While that program runs, the distribution does. Going to sleep (ADR 0010) is letting it end, and
  the distribution follows on its own.
- **Talking to the agent:** over vsock, as in the VM on the Mac, which is `AF_HYPERV` on
  Windows' side. From a program of an ordinary user, without an entry in the registry, the first connection took
  2.3 ms, a byte there and back 68 µs, and 1,000 at once all worked. Each way ends by itself, and a
  connection that nobody reads does not stop the others, as it does on a Mac (ADR 0019). At least 2.6 GB/s came
  out of the VM and 0.8 GB/s went in, with Python at that end **[seen]**. In the box the agent listens on Unix sockets; the launcher, which is
  outside, passes one to the other, and accepts only connections from the host's address.
  All distributions share the VM's vsock ports, so the launcher takes free ones and prints
  them first, with the VM's ID: a program in another distribution cannot wait for us on a
  known one. Windows is CID 2, and a program in the VM reached no listener in the same VM, by CID 1 or
  any other **[seen]**. A port where nobody listens is not refused: connecting hung for 30 s **[seen]**. So
  the daemon learns from the launcher that it listens, and has a limit of 5 s. Hyper-V's documentation asks for
  each such port to be written into the registry by an administrator [R12]. For WSL's VM that is not needed
  **[seen]**.
- **Not needed after all:** the same bytes over the standard input and output of
  `wsl.exe`, many streams in one, which needs `hidecore-stream` to carry more than one.
  **Not** TCP on `localhost`: any program of any
  user of the computer could connect, and Docker is all that the user can do.
- **At login:** an entry of the user's in the registry's `Run` key [R13], which opens the app, and the app
  starts the daemon. The daemon writes it and `hidecore stop` removes it
  ([ADR 0035](0035-hidecore-starts-at-login-unless-told-not-to.md)). Nothing starts the daemon again if it crashes: the app and the command
  line do when they find it gone.

*Considered:* a Windows service. It is installed by an administrator, runs as somebody
else than the user, and WSL's distributions belong to a user.

### 4. Docker's named pipe and context

- **Our own pipe**, `\\.\pipe\hidecore-docker-<user>`, and one for the control protocol,
  as [ARCHITECTURE.md](../ARCHITECTURE.md) has them. The name `docker_engine`, where
  Docker's tools look without a context [R14], is left to whoever has it.
- **Who may open it:** without being told, Windows lets everybody read from a new pipe
  [R15]. Ours name the user alone, refuse other computers, and must be the first of their name,
  so that no other program can take the name before and listen in. Tokio needs an `unsafe`
  call for the first: it goes to `crates/hidecore-platform/src/windows/`, which joins the
  folders where that is allowed.
- **Messages, not bytes:** Docker's own pipes are in message mode, because a byte pipe
  cannot say "that was all my input" and stay open [R16]. `docker run -i` and copying into a
  container depend on it. An empty message says it. `hidecore_platform::ipc` makes of it the
  end that a Unix socket has, so nothing else knows of messages.

  *Tried, 2026-12-23:* `docker exec -i` of Docker's own command line at a pipe of ours, with
  5 bytes and with 300,000. Such a pipe has to be read message by message: read as bytes, an
  empty message that comes right behind others is taken with them and never seen, and the
  reader waits for ever. Wine does not do that, and hid it.

  *Tried, 2026-12-24:* Docker's command line does read bytes, and heard no end if it was late:
  20 of 60 `docker exec -i` with 930 kB of output and the input held open hung. So the empty
  message is said again and again until the connection is let go, by a clock of its own.

  *Tried, 2026-12-24:* 3,000 connections to a published port at once. Windows refuses to connect
  into the VM while its queue is full (`WSAENOBUFS`), where TCP would have them wait: about
  1,100 got nothing. They try again now, for as long as connecting may take, and the launcher
  may open as many files as the agent. 9,000 of 9,000 got their answer, the slowest after 4 s.
- **The context** `hidecore` is written as on the other systems, with the address
  `npipe:////./pipe/hidecore-docker-<user>` (ADR 0030). `docker.exe`, Compose and buildx come in the
  installer, and their folder goes into the user's `PATH`.
- **From other distributions:** `docker` typed in the user's Ubuntu does not reach us at
  first. A socket under `/mnt/wsl`, which all distributions see [R2], would do it, and would open
  our Docker to every program in all of them. It is to be a choice, later.

### 5. Paths, folders and file events

- **Windows paths.** `docker run -v C:\src:/src` sends the path as it is typed, and the engine
  takes it apart at the colons [R17]: it is an error. So the daemon translates the
  sources of bind mounts in the requests that create containers, and back in the answers.
  This is the first time that it changes what passes through ([ADR 0003](0003-moby-in-the-guest.md)).
  Nothing in the guest can do it, as the engine refuses the request first. It is one function with tests, for
  `Binds`, `Mounts` and a local volume's `device`, and leaves everything else as it came.
  Paths as Git's shell writes them, `/c/src`, are drives too. A share of another computer,
  `\\server\share`, is none.

  *Built, and tried 2026-12-23 on Linux,* with Docker 29.10.1 behind it, whose `/mnt/c` was a
  folder: `docker run` with `-v` and `--mount`, `inspect`, `ps`, `exec -i` and `run -i` with
  megabytes, `cp`, `save` and `load`, `build`, a volume that is a folder, `logs -f`, `events`, and
  Compose, which finds its containers unchanged the second time. Not translated: Swarm's services.
  A client that takes over a connection without saying `Upgrade` cannot send anything after that;
  Docker's own say it.
- **What the box sees:** the folders in `shares.paths`, the user's own by default, mounted by the
  launcher through WSL's `drvfs`, and nothing else of the drives. In the box a folder is where
  WSL's users look for it: `C:\Users\ana` is `/mnt/c/Users/ana`.
- **Owners:** without the option `metadata`, `drvfs` says that all files are of one user, who is
  named when it is mounted [R3]. We name the one who is root in the box. Programs that are
  another user in their container get by with the permissions; `git` and databases on a
  share will complain (assumed), and our kernel patch that solves it on the Mac cannot be had.
- **Speed:** Microsoft [R18] and Docker [R19] both say that files on Windows' side are slow
  from Linux, and to keep them on Linux' side. Hybrid folders
  ([ADR 0017](0017-hybrid-folders-through-an-oci-runtime.md)) help here most of all. WSL has a
  setting for virtio-fs, experimental and off [R3]: it is the user's to change.
- **File events** do not come through [R19]. The daemon watches the folders that containers mount, as
  on the Mac (ADR 0015); on Windows the `notify` crate uses `ReadDirectoryChangesW`, which
  drops events when many come at once and says so [R20]. The agent then raises the event by
  setting a file's mode to the one it has: a *nudge*. How much Linux keeps of the drives decides what that is
  worth. On the owner's computer, right after a change on Windows and without any nudge **[seen]**:

  | Mount | A changed file | Shared `mmap` for writing, SQLite's WAL | Speed, WSL's own against `0x7` |
  |---|---|---|---|
  | **`cache=0x5`, as WSL makes it** (`mmap`) | right in every case: grown, shrunk, renamed over, deleted, new | work | 20,000 names 8.2 s against 4.4 s, 4,000 files read 7.5 s against 2.6 s |
  | `0x7`, `0x3` | **keeps its old size until its own nudge:** one that grew is cut off, one that shrank cannot be read | | |
  | `0x1`, none | right | do not work | |

  **Contents have to be right without events,** so the launcher leaves the mount as WSL makes it. Machines have the same.
  On it a nudge is heard only directly in the mounted folder, and not below: once nobody holds a folder, Linux makes it anew for
  whoever looks next, and an event on the one is not heard on the other. **A folder that is held from before the
  watcher came stays one and the same,** and then every depth hears it. So the box holds folders, where they are on 9p (`hold.rs`):

  - When a container starts, `runc`'s wrapper has the folders that it mounts held, with all below them, breadth first,
    and waits for that 5 s at most. 392 folders took 0.6 s one after the other **[seen]**; it reads eight at a time now.
  - A new folder is held before anybody hears of it. Deleted ones are let go, and all of them when no container mounts them any more.
  - Not `node_modules` and `.git`, and no more than 10,000 in all, which the log says when it happens.
    No more are read than can be held: of a folder with 40,000 below it that takes 1 s, where reading all took 16 s **[seen]**.
  - Nobody else waits for that. Every container's start asks, also of one that mounts nothing of the computer's, and
    file events of all projects come by here.
  - **A folder that a container makes itself is not heard** until its watcher starts again: it is watched before it can be held.
  - **In machines only the top of a watched folder is heard.** A machine has the whole home, and its watches are seen
    once they are there. Who needs more has the files in the machine, where they are faster, too.

  chokidar 6.0.1 in a container heard 24 of 24 changes at four depths that way, 37 ms (median) after the write, and 500
  new files in 1.0 s **[seen]**, with the folders held by hand. The code that holds them was tried over 9p in a Linux VM.

### 6. Ports and names

- WSL's own forwarding to `localhost` looks at what listens in the network that the
  distributions share [R2, R21]. The box has a network of its own, so WSL sees nothing of it and
  the daemon opens the ports, as on the Mac: the same address, the same messages when one is
  taken, the same waking of what sleeps. Both ways WSL's network can be set up, `nat` and
  `mirrored`, are then the same to us (assumed).
- Windows lets a user listen on ports below 1024 (assumed), so names answer on port 80 where
  nothing has it. IIS and others often do.
- The firewall asks once when a program listens for other computers (assumed). Ports on
  `127.0.0.1`, our default for names, do not make it ask.
- Browsers find `*.localhost` by themselves; for other programs ADR 0021 already says what is
  missing on Windows.

### 7. Machines

They are those of Linux ([ADR 0023](0023-linux-machines.md)), in the same box. What is of Windows, all of it
**[seen]** on the owner's computer with Alpine 3.25, Ubuntu 26.04 and Fedora 45:

- **The terminal** is Windows' console, in raw mode, whose size and keys go through the same session as elsewhere. The app
  opens a shell in a console of its own, which the user's default terminal takes over. No `cmd` is between, which
  would read signs in a path.
- **Folders** are where the box has them, `/mnt/c/Users/ana`, for the machine's own user. Of the drive only they are
  there, and hideCore's own folder in them is empty.
- **`host-exec`** starts a program of Windows as the user, with the variables that a new terminal would have, and with a
  console of its own (ConPTY) if the caller has a terminal. That one goes on below what is shown. A name is looked for
  on the `PATH` with its ending, never in the folder it comes from: a machine may write there. Nothing is started while
  the daemon has an administrator's rights. All that was started ends with the caller, through a job object.
- **`ping`** of the internet gets no answer. The network that carries it out is the one that all distributions share, and
  its `ping_group_range` lets nobody send echoes without being root. To change it would change the user's other
  distributions, so it stays.
- **The kernel's log** is that of all distributions. `syslog` is refused in machines, on every system
  ([SECURITY.md](../SECURITY.md)).

### 8. Memory and disk go back

- **Memory:** WSL gives back what programs free, and with its default, `dropCache`, what
  Linux keeps of files too [R3, R18]. Our work is to end the box when nobody uses it
  (ADR 0010). If the user has other distributions, the VM stays with theirs.
- **Limits:** `[vm]` in our `config.toml` limits the box's cgroup, as on Linux. We never write
  `.wslconfig`: it is the user's, and changes all distributions.
- **What Activity shows** is the box's own count. The VM's process, `vmmem`, holds all
  distributions: naming it would blame hideCore for Ubuntu.
- **Disk:** the disk's file grows and does not shrink by itself: what is deleted in the box makes room
  there, not on `C:` **[seen]**. Two things in WSL change that.
  - `wsl --manage <name> --compact` compacts the disk of one distribution, without an administrator and
    without `wsl --shutdown` [R26]. It came with the pre-release 2.9.8, so 3.0.1 is the first stable version
    that has it; 2.7 does not (assumed, from the numbers). WSL discards the free blocks first and says
    nothing if that fails, so only the file's size tells what came back.
    **[seen]** with WSL 3.0.5, on a distribution made for it: a file of 6.3 GB, all but 0.5 GB of it deleted,
    was 0.5 GB after 7 s. One of 12.1 GB with every second file deleted was 6.7 GB after 16 s, and the files
    left were the same. An engine's disk of 70.0 GB, after volumes were deleted, was 51.3 GB in 57 s, and
    came up with the same images, containers, volumes and machines, and the same data where that was compared.
  - A **sparse** disk gives space back as files are deleted **[seen]**. WSL calls it experimental [R22], and
    there are open reports of disks that then refused writes or no longer attached [R27]. We do not turn
    it on.

  So giving space back is an action, for when the user asks, and never happens by itself:
  - Compacting ends what runs in the distribution without a word **[seen]**, so our engine is stopped
    before, as it is for an update, and nothing starts it meanwhile.
  - It holds up the other distributions for some seconds. A new command in another one waited 12 s while the
    disk of 70 GB was compacted, which took 57 s, and 18 s in a shorter run on a busy computer. So
    did `wsl -l`. What ran already went on, `docker exec` too **[seen]**. By the source it is the discard, at the
    beginning, that they wait for [R26]. The question names the distributions that run.
  - Ending `wsl.exe` does not end it: WSL goes on, and refuses to start the distribution until it is
    done **[seen]**. A power cut in the middle is not tried.
  - There is a report, open and without a known cause, of a disk that no longer attached after
    DiskPart had compacted it [R28]. It was another tool and an older WSL, but it is all of a user's data:
    where a drive has the room, the disk's file is copied before. Without the room, the user decides, and
    the default is not to go on.
  - The copy is deleted only if WSL said that it worked, and once three things are so: Docker and the agent
    name all that they named before, ext4 could read what it knows of every file and folder, and it has
    counted no error more than before (`errors_count`). ext4 checks its sums of those as it reads them. It has
    none of what is in the files, so that is not compared: it would take as long as the copy, and what runs
    has already changed some of it. After a failure the copy stays, also if all of that is so. **[seen]** on a
    small disk that was damaged on purpose: a broken folder was found, a broken file was not. To look through
    406,000 files on a disk of 107 GB took 10 s the first time.
  - It is `hidecore compact`. It trims inside first, and says so if that fails, where WSL would not. The engine
    runs meanwhile, and it goes 1 GB at a time, so that the user sees how far it is and can leave it there
    with nothing changed. The distribution is mounted with `discard`, so most was told when it was deleted:
    on a disk of 107 GB that was just started, a trim took 1 s and a second one nothing **[seen]**. Once, on
    one of 64 GB, it took three minutes. We do not know why, and could not repeat it.
  - From there on the daemon goes on by itself, so closing the terminal does not end it. Meanwhile it starts
    nothing, and a client gets the reason instead of a wait.
  - `wsl --terminate` returns after 0.05 s, but the file system is closed up to 2 s later: a copy that was
    begun at once lacked it in all of three runs **[seen]**. WSL holds the file open for more than 170 s, so
    there is nothing to wait for. The copy is compared with the disk, and what differs copied again, until
    nothing does.
  - What was there before is written down beside the disk with the place of the copy. If the daemon ends in
    the middle, the next one waits for WSL to finish. A copy that was not whole is deleted at once: the disk
    was not touched yet. If WSL had said that it worked, the next daemon looks as this one would have. If
    not, nobody knows how it ended, and the copy stays. `hidecore status` then says where it is.
  - What stops hideCore does not stop it there. `hidecore stop` and an update are refused with the reason
    before anything is closed, a signal waits for the end, and removing hideCore waits too. Quitting the app
    leaves the daemon as it is. A shutdown of Windows cannot be held up by a program without a window that is
    seen: the question says not to do it, and the copy is what is left then.
  - WSL answers `E_ILLEGAL_STATE_CHANGE` to a start while it compacts. It may mean something else by it, so
    after 3 s the log, `hidecore status` and the app say what hideCore waits for, in WSL's own words too. After
    ten minutes it gives up.
  - Less than 1 GB is not worth stopping everything for: then nothing is done.
  - The note is written to a new file that then takes the old one's place, so that a power cut leaves one of
    the two whole. One that cannot be read is said once, with where to look for the copy, and put aside.
  - The copy has a name of its own, and the note says which file it is by the drive's own number for it, of 128
    bits: on ReFS, as a Dev Drive has it, the older one of 64 is not unique.
    Only that file is ever deleted: one that has taken its name stays.
  - All volumes are in the copy. What is made in the root of another drive can be read by every account of the
    computer, so hideCore's folder there and the file are the user's alone from the start. A drive that keeps
    no rights, as exFAT, is never chosen, only named by the user. The question says what is in the copy, and
    `--yes`, where nobody reads that, copies to another drive only if it is named.

**Standing still before the drive is full.** Below 1.5 GB of free space the daemon freezes the box, and has it go on
from 2 GB. *Tried, 2026-12-25, on one Windows computer*, with a number taken off what the daemon reads, so that
the drive itself was never full: files that a container wrote meanwhile were whole in the end. But a frozen box is only its programs. What
they wrote before, WSL's Linux goes on writing, up to a fifth of its memory: with 26 GB of that the disk
grew by 1.8 GB more after the freeze, beyond what was left. So the launcher, as root, can set the kernel's limit for
hideCore's own disk (`/sys/class/bdi`, `max_bytes` with `strict_limit`) to 1 GB. *Tried on the same computer*: at 2.5 GB left,
one container wrote, and eight files at once. The drive never had less than 1.37 GB, and the files were whole.

- **The limit is there only while there is little room.** On a slow drive that is nearly full a file of 1 GB took 14.9 s with it, against
  4.7 s without, each the median of five; 24,660 small files took 5.7 and 5.3 s. So the daemon asks for it below 3 GB and as much more as Linux may
  keep, which is a fifth of WSL's memory, and takes it back 1 GB above that. What Linux already keeps by then still has room.
  The daemon looks at the drive the more often, the nearer it is to that. *Not tried yet.*
- With 256 MB the disk grew by no more than the last 128 MB after the freeze; with 128 MB, 1 GB took 30.9 s.

### 9. The installer

As the roadmap has it and the owner decided: Inno Setup for the current user, like hideTerm's.
What this design adds:

- WSL missing or too old is said in the app, not in the installer, with the one command that
  helps: `wsl --install --no-distribution` or `wsl --update`. The first needs an administrator and a
  restart [R23]. The installer says it too where WSL is missing, on its last page, and turns
  nothing on.
- The oldest WSL that will do is the first with a kernel of 6.7 or newer, for programs of other
  processors in a user namespace, and with `wslinfo --vm-id`. Which release that is has to be
  looked up on a computer.
- Closing the daemon before its files are replaced goes through `hidecore stop --for-update`, which
  ends the distribution as well, and the app. The entry at login stays, and what ran runs again
  after an update without questions. The app starts the installer of a newer version itself, when
  the user says so ([ADR 0022](0022-the-app-replaces-itself-whole.md), 12 to 15).
- Removing hideCore runs `hidecore leave`: it stops, and takes back the entry at login, its
  folders in the `PATH`, the context and what Docker was told of Compose and buildx. The data
  stays: the distribution, `~/.hidecore` and `config.toml`. The question before it says so, and
  names `hidecore delete`, which goes with the program.
- Over an installed one, a page before it begins says what stops meanwhile. An update from the
  app has asked already, and shows no page.
- It is not for Windows on Arm. The programs would run there, but WSL's Linux is for that
  processor, and the guest in the package is not.
- `scripts/package-windows.ps1` builds it, and the sources that go with it (ADR 0025), from the
  guest that the Guest workflow made.

*Tried, 2026-12-23*, for a user of its own on a computer with WSL 3: installing, opening, a newer one
over it, and removing it, with the app open and a container running. Nothing asked for an
administrator. Docker answered some seconds after the app opened for the first time. During an
update a container's site was away for 8.7 s and came back by itself. After the removal only the data was
there, Docker's `config.json` was what it had been to the letter, and installing again brought the
container back. Without a signature Windows says of a downloaded one that its publisher
could not be verified. A computer without WSL was not seen: only the page that tells of it.

*Tried, 2026-12-24*, with the file of the 0.6.0 release. Edge 159 holds the download back as one that "isn't
commonly downloaded", and has it under another name until the user keeps it. Chrome 159 says nothing. Opened in
Explorer, SmartScreen stops it as an unrecognized app of an unknown publisher, and has **Run anyway** under **More
info**. The guide goes by that. A first installation where hideCore had never been was ready for `docker run` in a new
terminal, and 0.5.1 became 0.6.0 by the app's button. What comes after **Keep anyway** and **Run anyway** was not
seen, nor what Firefox says.

## What nobody has seen yet

1. A sleeping and a hibernated computer, also what a machine and its clock make of it, a changed network, a VPN, Windows on Arm, and Windows 10.
2. An update from one version to the next, and removal, with the installer on a clean Windows.
3. Memory: what `vmmem` holds a minute after a build ended, with the box up and gone.
4. The end of input with a real engine: `docker run -i`, `docker cp`, `docker load`, Compose's `watch`, from PowerShell
   and `cmd`.
5. Files: `npm install` in a Windows folder, with and without a hybrid folder; names that differ only in case; long
   paths; links.
6. WSL's setting for virtio-fs, over which it mounts by itself.
7. What antivirus makes of the installer, and it and SmartScreen of a program that starts `wsl.exe` at login.

## Consequences

- The agent, its environments, machines, names, builds and files are the Linux ones. New are a
  `Backend` that starts `wsl.exe`, sockets of two more kinds, the translation of paths, the
  login entry and the installer.
- The daemon and the control protocol were written for Unix sockets. They compile and pass
  their tests on Windows now, with an engine that is not there
  ([ARCHITECTURE.md](../ARCHITECTURE.md), Windows host, has what is left).
- We depend on a VM that somebody else updates and that `wsl --shutdown` ends at any time. The daemon has
  to take that for what it is, a stop, and start again at the next use.
- A hole in the kernel's user namespaces leads into the user's other distributions and drives.
  [SECURITY.md](../SECURITY.md) says so.
- What the Mac does through our kernel's patches is worse here: owners on shared folders, and
  file events in folders that a container makes. The guide has to advise keeping projects on Linux' side or in a machine.
- That VM's wall clock was seen to jump 15 s ahead and back, every few seconds, on a computer whose own clock was
  off. Timeouts go by the monotonic clock, and file times of Windows are compared with others of Windows.

## What was read

| | Where |
|---|---|
| R1 | WSL's `src/linux/init/main.cpp`, the `CLONE` that starts a distribution: <https://github.com/microsoft/WSL/blob/master/src/linux/init/main.cpp> |
| R2 | WSL's technical documentation, "Init": <https://github.com/microsoft/WSL/blob/master/doc/docs/technical-documentation/init.md> |
| R3 | "Advanced settings configuration in WSL": <https://learn.microsoft.com/windows/wsl/wsl-config> |
| R4 | WSL's `src/windows/service/exe/LxssUserSession.cpp`, the lifetime callback and `_VmCheckIdle`: <https://github.com/microsoft/WSL/blob/master/src/windows/service/exe/LxssUserSession.cpp> |
| R5 | WSL's `src/windows/common/HcsVirtualMachineBackend.cpp`, `DefaultConnectSecurityDescriptor`: <https://github.com/microsoft/WSL/blob/master/src/windows/common/HcsVirtualMachineBackend.cpp> |
| R6 | WSL's `src/linux/init/wslinfo.cpp`: <https://github.com/microsoft/WSL/blob/master/src/linux/init/wslinfo.cpp> |
| R7 | The kernel's settings, branch `linux-msft-wsl-6.18.y`: <https://github.com/microsoft/WSL2-Linux-Kernel/blob/linux-msft-wsl-6.18.y/arch/x86/configs/config-wsl> |
| R8 | "WSL container": <https://learn.microsoft.com/windows/wsl/wsl-container> |
| R9 | "Basic commands for WSL": <https://learn.microsoft.com/windows/wsl/basic-commands> |
| R10 | "Build a custom Linux distribution for WSL": <https://learn.microsoft.com/windows/wsl/build-custom-distro> |
| R11 | "How to manage WSL disk space": <https://learn.microsoft.com/windows/wsl/disk-space> |
| R12 | "Make your own integration services": <https://learn.microsoft.com/windows-server/virtualization/hyper-v/make-integration-service> |
| R13 | "Run and RunOnce registry keys": <https://learn.microsoft.com/windows/win32/setupapi/run-and-runonce-registry-keys> |
| R14 | Moby's `client/client_windows.go`: <https://github.com/moby/moby/blob/master/client/client_windows.go> |
| R15 | `CreateNamedPipe`: <https://learn.microsoft.com/windows/win32/api/winbase/nf-winbase-createnamedpipea> |
| R16 | Moby's `daemon/listeners/listeners_windows.go`, and go-winio's `pipe.go`: <https://github.com/moby/moby/blob/master/daemon/listeners/listeners_windows.go>, <https://github.com/microsoft/go-winio/blob/main/pipe.go> |
| R17 | Moby's `daemon/volume/mounts/linux_parser.go`: <https://github.com/moby/moby/blob/master/daemon/volume/mounts/linux_parser.go> |
| R18 | "Comparing WSL versions": <https://learn.microsoft.com/windows/wsl/compare-versions> |
| R19 | Docker's "WSL 2 best practices": <https://docs.docker.com/desktop/features/wsl/best-practices/> |
| R20 | `ReadDirectoryChangesW`: <https://learn.microsoft.com/windows/win32/api/winbase/nf-winbase-readdirectorychangesw> |
| R21 | WSL's technical documentation, "Localhost", and `src/linux/init/localhost.cpp`: <https://github.com/microsoft/WSL/blob/master/doc/docs/technical-documentation/localhost.md> |
| R22 | WSL's messages, `MessageSparseVhdUnsafe` and `MessageCompactionStart`: <https://github.com/microsoft/WSL/blob/master/localization/strings/en-US/Resources.resw> |
| R23 | "How to install Linux on Windows with WSL": <https://learn.microsoft.com/windows/wsl/install> |
| R24 | "Mount a Linux disk in WSL 2": <https://learn.microsoft.com/windows/wsl/wsl2-mount-disk> |
| R25 | WSL's `src/linux/init/drvfs.cpp`, `MountFilesystem` and `MountPlan9Share`: <https://github.com/microsoft/WSL/blob/master/src/linux/init/drvfs.cpp> |
| R26 | WSL's `--compact`: <https://github.com/microsoft/WSL/pull/40481>, and `CompactDistribution` in `LxssUserSession.cpp` of 3.0.5: <https://github.com/microsoft/WSL/blob/3.0.5/src/windows/service/exe/LxssUserSession.cpp>, read on 2026-12-24 |
| R27 | Reports on sparse disks: <https://github.com/microsoft/WSL/issues/42581>, <https://github.com/microsoft/WSL/issues/41837>, read on 2026-12-24 |
| R28 | A report on a disk compacted with DiskPart: <https://github.com/microsoft/WSL/issues/42545>, read on 2026-12-24 |
