# What can reach what

The surface of hideCore on a Mac: what a container, a Linux machine, a web page and
another user can each get to, and what keeps them from the rest. What is different on Linux
and on Windows has sections of their own ([Linux](#on-linux), [Windows](#on-windows)). It was read through
and tried before the first release (2026-12-22), in QEMU with a Linux host in the
Mac's place unless it says otherwise.

## Whom hideCore trusts

- **The user, and every program that runs as the user.** Who can open the Docker socket
  can mount the home folder, so it can do what the user can.
- **The VM's root,** as far as the VM goes. It is not trusted with the Mac.
- **Not** what runs in a container or a machine, a web page, an image, or what the network
  answers.

## The sockets on the Mac

`~/.hidecore/run` has three: Docker's, one that only watches, and the control socket. The
folder is the user's alone (0700), and each socket too (0600).

- They cannot be reached from the VM through a shared folder: a socket is of the kernel that
  made it. One in a shared folder of a machine refused the machine's user and root, and on
  the Mac, through Apple's file server, one refused a container.
- **`-v /var/run/docker.sock:/var/run/docker.sock` gives a container all of the user's
  folders,** as with every Docker.
- `~/.hidecore` is covered in the machines. A container that is given the whole home folder
  has it. The keys in it are for the machines' `ssh`, which answers only through the control
  socket, so they open nothing from there.
- **A container that may write the whole home folder can do what the user can,** on every system. It can
  change the settings of the user's shell, and `~/.hidecore/commands.json`, the list of the machines that may run
  commands on the computer, which counts from the daemon's next start. Give a container the project's
  folder, not the home.

## From a container

| To | |
| --- | --- |
| The agent, and the Mac over vsock | No. Docker's rules refuse the socket, and with `--privileged --network host` nothing answers: the agent takes only the host, and the Mac listens for nothing. |
| The Mac's folders | Those it is given. |
| Containers and machines | Containers as in Docker. A machine by its address, with all that listens there on more than its loopback. |
| The Mac's own network services, and the network | Yes, through the VM's address, as with other engines on a Mac. |
| Another project's name | Not any more: see [below](#found-and-fixed). |
| With `--privileged` | The VM's root: every container, volume and machine, and from a machine that may run commands on the Mac, the Mac ([ADR 0023](adr/0023-linux-machines.md)). |

## From a machine

| To | |
| --- | --- |
| The agent, and the Mac over vsock | No, its root neither. |
| The Mac's folders | Those of its settings, read-only where they say so, also for its root. By default the home folder, to write: a program there can change what runs on the Mac, such as the shell's settings. For code you do not trust, make it with `--no-share`. |
| Commands on the Mac | Only one that is allowed. Web addresses in the browser, five a minute, from every one. |
| The Mac's `localhost` | Each port it listens on is there too, if nothing else has it. So it can stand where a server of the Mac's is not running just then. `--no-ports` keeps it out. |
| Containers and machines | Machines, and the ports that containers publish; not the containers' own addresses. |

## From a web page

Any site the user has open can send requests to `localhost`, and so to published
ports, to the machines' ports and to the names under `hidecore.localhost`. It cannot read
the answers, unless the server there allows it. A development server should not take a
request for the user's word.

- **Port 80 leads by `Host`,** and only a name under our suffix leads anywhere by itself. A
  site that makes its own name lead to `127.0.0.1` gets what the user published on port 80, or
  a page that says nothing of what runs.
- Over HTTPS, if the user set it up, each request goes by its own `Host`, and a handshake for
  another name is passed on unread or closed.
- What hideCore answers itself has no scripts, and every name in it is escaped.
- From the network the port answers only what a container published for every address.
- **All names are one site to the browser.** A page of one project can set a cookie for all of
  `hidecore.localhost`, and `SameSite` does not keep them apart. Two projects that do not trust
  each other belong in two browser profiles.

## Kubernetes

Off until the user turns it on ([ADR 0038](adr/0038-kubernetes-is-k3s-on-our-docker.md)).

- **Who may use the cluster can do what the user can.** A pod may ask for any shared folder (`hostPath`) and for
  `--privileged`'s rights, as a container may. So the key to it is worth as much as Docker's socket: it is in
  `~/.kube/config` and `~/.hidecore/kubeconfig`, which only the user can read, and counts for a year at most. A pod's own
  account may do next to nothing in the cluster, unless a manifest gives it more. That is Kubernetes' to keep.
- **Nothing of it is open to the network.** Its API, load balancers and node ports listen on `127.0.0.1` and `::1`
  only, whatever a manifest says. The API answers nobody without a key.
- **Every service with pages has a name,** which any program of this computer reaches, as it reaches a container by its
  own, and a web page can send requests to it blindly. A network policy does not keep these out, since they come from the
  node. The label `hidecore.http.port=none` takes one service's name away, `domains.enabled = false` all.
- **What is meant for a service stays in the engine.** Without a rule of its own a request for the cluster's addresses would
  go to whoever has them in the user's network. They have a route that leads nowhere instead.
- **What it downloads** is told apart by its checksum: k3s's image by its digest, and `kubectl` from `dl.k8s.io` by its
  SHA-256. What a manifest names comes from wherever it says.

## Serial ports

On a Mac, off until the user turns the section on, and then none is given until the user gives it
([ADR 0046](adr/0046-usb-devices-by-the-system-s-own-way.md)).

- **A port that is given is open to all of the VM:** to a container that asks for it, to every privileged one, and to
  machines for which it was chosen. No other machine sees it. Who can write to a board can put another program on it.
- **It is known by its serial number,** and one without by where it is plugged in. Another board does not take its place
  by itself, unless it says the same number of itself.
- **What Linux sends is not believed:** the daemon speaks with the port alone, holds 64 KB at most each way, and hangs up on what
  no serial adapter is ever sent. No other device of the Mac's can be asked for this way.

## Windows of Linux programs

On a Mac, off until the user turns them on, and a container has them only when it is given the way
([ADR 0040](adr/0040-linux-programs-have-windows-of-the-computer-s.md)).

- **A program can open windows. Only while one of its own is in front** does it get keys, and can it read copied text or
  copy some itself. It sees neither the screen nor other programs' windows. A machine has a switch
  of its own for this, and it is off in one that was made without folders.
- **A window can look like anything,** also like one of the Mac's. That of a machine's program ends its title with the
  machine's name, and the Dock has all of them under Linux Programs. Nothing says which container a window is of.
- **X11 programs that share a server can read each other's keys,** see each other's windows, type into them, and have one
  clipboard. Each machine has a server of its own. Containers that are
  given `/run/hidecore/x11` share one. In `/run/hidecore/windows` there is no way to it.
- **What draws them on the Mac** is a program apart, which takes pictures, sizes and text from Linux and nothing else. In the
  VM the compositor and the X servers run each as a user that nobody else is, with no folder of the user's, no device, no
  network, and a limit to their memory.

## On Linux

There is no VM on Linux: Docker runs in a box of the user's own namespaces, without root
([ADR 0028](adr/0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md)). Everything above
holds there with the box in the VM's place, but for this:

- **The kernel is the computer's.** Root in the box is the user outside, whatever Docker gives a
  container. `--privileged` with the PID, network and IPC of the host and all of `/` gets the
  box's: no disk, no setting of the kernel, no process or `/etc` of the computer.
- **A hole in the kernel is a hole in the box.** Namespaces give a user's programs parts of the
  kernel that otherwise only root reaches: mounting, firewall rules, overlays. Holes were found
  in those parts before, and one of them can make a container root on the computer. On a Mac the
  same hole leads to a VM, which holds nothing but hideCore's data and the shared folders. So keep
  the kernel up to date, and run what you believe to be hostile in a VM. Ubuntu closes these
  parts to programs that it does not know. Letting hideCore in opens them to hideCore, not to
  other programs.
- **`/dev/kvm` is in the box** where the user may open it, and in a container with `--device /dev/kvm` or
  `--privileged`. It is one more part of the kernel within reach. Any other container has no such device and cannot
  make one.
- **Who gets out of a container into the box is the user**, with the user's folders that the box
  has: the home, `/tmp` and where other disks are mounted.
- **Sockets in a shared folder answer.** On a Mac they are of another kernel. A container that is
  given the whole home folder can reach hideCore's own sockets in `~/.hidecore/run`, and those of
  other programs that keep one in the home or in `/tmp`. That is as with every Docker on Linux.
- **What listens only on the computer's loopback stays out of reach.** `pasta`, which carries the
  box's network, would open it by default, at the gateway's address. hideCore turns that off.
- **A machine has user IDs of its own,** which are nobody's on the computer
  ([ADR 0031](adr/0031-on-linux-a-machine-has-ids-of-its-own.md)). What breaks out of one
  reaches only what everybody may: nothing of the user's, of a container's or of another
  machine's that is not open to all.
- **Unless it was given a folder.** Then its user is the user of the computer, and what breaks out
  has the user's files, those of a container's root, and those that the users of other machines
  with folders have. A machine for programs that you do not trust gets `--no-share`.
- **A machine does not read the kernel's log,** also where the computer lets everybody
  (`kernel.dmesg_restrict` is 0): it is of all that the computer does. A machine has no `/dev/kmsg` and
  cannot make one, `/proc/kmsg` is not open to it, and a filter refuses it `syslog(2)`. On a Mac, where the log is
  only the VM's, it is the same.
- **Ports below 1024** are not a user's to listen on, so nothing of hideCore's is there.

`scripts/check-box.sh` tries the first, the third, the fourth in part, and the sixth of these on a running
hideCore, and `scripts/check-machine.sh` the two about machines.

## On Windows

Docker runs in the same box as on Linux, in a WSL distribution of hideCore's own
([ADR 0033](adr/0033-on-windows-the-box-runs-in-a-wsl-distribution.md)). WSL runs all of the user's
distributions in one VM with one kernel, so what "On Linux" says of the computer's kernel holds for that VM's.

### Who can open the pipes

- **Only the user,** also not another account that may use the computer, and nobody from another computer. That holds for
  all four: Docker's, the one that only watches, the control pipe and the app's.
- **Nobody can stand in for hideCore's daemon.** A pipe's name is free to whoever takes it first. The daemon does not start
  where one of its names is taken, and hideCore's own programs talk to no pipe of such a name that is not
  the user's. Docker's own tools do not look.
- **A pipe is in no folder,** so no share leads a container or a machine to one. `-v /var/run/docker.sock:…` still gives a
  container the engine, and with it all shared folders.
- **The launcher's two ports** on vsock take connections from Windows alone, and there WSL lets only the user and the
  system make them.
- **The key for the machines,** its folder and the `ssh` files beside it are the user's alone, which is looked at
  each time the daemon starts. The rest of `~/.hidecore` has the rights of the folder it is in: who moves it to a
  drive where others may write lets them change hideCore's files.

### What a container and a machine can reach

- **Of the drives, the shared folders,** by default the user's own. Nothing else is mounted in the distribution, and
  WSL starts no Windows program from it. What gets out of a container into the box has all the shared folders. A machine
  has those of its settings, and never hideCore's own two folders in them: `~/.hidecore`, and the one with
  the distribution's disk.
- **Root in the box is an ordinary user of the VM,** whose number nobody else has. A container with `--privileged` and
  everything of the host's writes no setting of the kernel, and sees no disk, process or mount of another distribution.
  Started by root instead, as the first trial did, the box let such a container set what the kernel runs as root.
- **What listens only on a loopback stays out of reach,** as on Linux: the box has a network of its own, and `pasta`
  is told to lead to none.
- **A port of hideCore's is hideCore's alone.** Windows lets two programs have one port if both say so, and gives the second the
  connections. hideCore's cannot be shared.
- **A hole in the kernel** leads into the user's other distributions, and from their root to all drives. Keep WSL up to
  date (`wsl --update`), and run what you believe to be hostile elsewhere.

### What the seal is for

WSL serves all of the user's drives to its VM over vsock, and namespaces do not keep a container from
vsock. Without more, `--privileged` would be a way around what is shared. So before the agent starts, a filter
refuses every way to a socket of vsock, for all that ever runs in the box and for good. `io_uring` is one of
those ways, so there is none in the box.

The daemon reaches the agent over vsock all the same: the launcher, outside of the box, takes the connection and
passes it on to a Unix socket. It opens its ports only once the box runs, so that the box inherits none.
`hidecore-guest vsock-ways`, in the box, tries every way.

### What `host-exec` allows

- **Nothing, until the user turns commands on for that machine** (`hidecore machine set NAME commands on`).
  Which machines may is looked up on Windows at each command, and the engine cannot add one. A new machine does not
  inherit it from a deleted one of its name.
- **The list is a file in `~/.hidecore`,** `commands.json`, which no machine sees. A container that may write the
  whole home folder can change it, as on [the other systems](#the-sockets-on-the-mac).
- **Then all that the user can do.** The command is a program of Windows with the user's rights and variables, not kept to
  the shared folders. Turn it on only for a machine whose every program you trust.
- **Never as administrator.** If the daemon itself was started as one, it refuses.
- **A name is looked for on the `PATH`,** never in the folder that the command comes from, where the machine
  may have put a program: that takes `./name`. What is passed to a `.cmd` or `.bat` stays words, or it does not start.
- **It ends when the caller leaves,** when the user turns commands off and when the engine stops, with all that it
  started. What a command leaves running after its own end goes on.
- **`xdg-open` works for every machine:** `http` and `https` addresses only, five a minute, which Windows opens in the
  user's browser.

## Other computers over SSH

Off until the user adds a server ([ADR 0039](adr/0039-remote-engines-through-the-user-s-ssh.md)).

- **Whoever has a server's Docker socket is root there.** While the app shows a server, that socket is forwarded
  to one on this computer: 0600, in a folder of the user's alone, and gone when the connection ends. Every
  program of the user can reach it then, as it can use the user's `ssh`. On Windows it is a pipe that only the user can
  open, not from the network, under a random name. No port is opened for it on any system.
- The way is the user's own `ssh`, with their keys and their `known_hosts`. hideCore keeps no key and no
  password, writes nothing in `~/.ssh`, and listens on no network.
- **A server that `ssh` does not know is a question,** with its name and its key's fingerprint, also when the user's
  settings would accept it, and for a jump host too. Nothing is chosen beforehand, and Enter does not say yes. One
  whose key changed is refused, and the app has no button to accept it.
- **What is typed for `ssh`** (a password, a passphrase, a code) goes to it and nowhere else. It is in no argument, no
  variable, no file and no log, and hideCore wipes it from its memory once `ssh` has it. The toolkit and the
  system, which bring the keys to the window, keep to their own rules.
- **`ssh` asks through a program that talks only to the app that started it:** over a socket in a folder of the
  user's alone, there only during the login, and with a random word that only that `ssh` was given. Another account cannot
  reach it. A program of the same user could read that word from the `ssh` process and put a question on the screen, as
  it could already read what the user types and use their `ssh`.
- **The words of a server are shown as its own,** in a frame, without control characters, and cannot take the form
  of the question about a key.
- For this connection the agent and X11 are not forwarded, and the user's other forwards are off.
- **What a server answers is not believed:** it has the same limits as our own engine's answers. Nothing it says is
  run, opened or made a path here, and a context's address that `ssh` could take for an option is refused.
- **What is done there names the server:** every question and every button that loses something. Each server has
  lists and a connection of its own, and an action goes only through the one it was asked for.
- **Pulling or pushing an image gives the server** the login that Docker has on this computer for that registry, and
  no other. Docker's own command does the same.
- A port that a new container publishes there is open to whoever reaches the server, as Docker does it. The form says so.
- A shell in a container there is the user's `ssh` in their terminal. Its command has a container's ID and the socket's
  path, and is refused if a shell could read one of its words as something else.
- Contexts over `tcp://` are listed and never followed.

Tried against a real `sshd`, on Linux: an unknown key, a changed one, a jump host with an unknown key and settings that
accept all of them, a wrong and a right passphrase, a stranger who calls the helper, a user who is not let in, an
answer without an end, a server that goes while it does something, and an app that was killed. On a Mac: an unknown
key, and a wrong and a right passphrase.

## Files that the agent reads

The app looks into volumes, images, containers and machines through the agent, which has all of the VM.

- Each path is opened by the kernel inside its root (`openat2`), wherever links point, and never
  on another file system. FIFOs and devices are not opened. The same holds for the files of a
  machine, which its root may have prepared.
- A copy on the Mac goes only into folders that the copy made. Names with `/`, `..` and the
  like end it; set-user bits are dropped; links are copied as links.

## Certificates

The engine trusts the CAs that were added to this computer, besides its own list
([ADR 0032](adr/0032-the-engine-trusts-what-the-user-added.md)).

- Who has the key of such a CA can already stand in for any site to this computer's programs. With
  this they can for a registry too, on a network that they control. An image named by its digest is
  checked by that. `[certificates] from_computer = false` turns it off.
- hideCore only reads them. To add one takes the user's password, root, or whoever manages the
  computer. On Windows a program of the user's can add one for that user, and with that for the
  user's browser and for the engine. A container cannot: it reaches files, and not the registry.
- The files of `~/.docker/certs.d` go to the engine as well, keys among them. There they are in
  memory only. A container with `--privileged` can read them, as it can all of the engine.

## Updates

Over HTTPS only, for a version that is newer, with the size and the checksum that GitHub
gives, and signed by the same developer with the same identifier, which is checked again right
before the exchange. None is put in place unless the user says so. An AppImage and the installer for
Windows have no signature yet, so there the checksum is all: see
[ADR 0022](adr/0022-the-app-replaces-itself-whole.md), 11 and 14.

The image that a hideOS computer is made from comes over HTTPS too. Its size and its checksums, packed and
unpacked, come from hideOS's own page, and one that differs is deleted. It has no signature: who can
change that page can change the image.

## Found and fixed

1. **The daemon could run out of files.** launchd gives a program 256, and it never asked for
   more: with that limit the Docker socket stopped answering at the 118th connection.
   It now allows itself 10,240, and a machine gets at most 256 ports on the Mac. Started by launchd, a signed
   0.7.0 answered 600 connections that were open at once.
   The agent in the VM came next: it had the kernel's 1024, and at some 500 connections to a
   published port it took no more, or powered the VM off. It has 524,288 now, and waits when
   there is nothing left. Containers and machines may ask for as many, where they had 4096.
2. **An image could take a project's name.** With the labels of a project in it, `docker run`
   alone moved `shop.hidecore.localhost` to the new container, with the browser's cookies for
   that name, and the app took the container for one of the project: removing the project
   removed it too. Now the labels of an image put nothing in a project
   ([ADR 0021](adr/0021-local-domains-are-names-under-localhost.md)).
3. **A shell's name was used as it came.** Docker allows only plain names, but the VM's root can
   answer in Docker's place, and the name went into the path of a file on the Mac.
   Others are refused now.
4. **On an Intel Mac the VM's kernel did nothing about the processor's own holes.** It is built up
   from an empty configuration, and the protections against Meltdown, Spectre and those after
   them were not on the list, up to 0.8.0. A container could have read the memory of the kernel, and so of
   every other container and machine. Now they are on, with what else distributions turn on
   (stack protector, checked copies from and to programs, a hardened allocator, no BPF for
   ordinary users). A system call costs 0.4 to 1 µs more; on a MacBook Pro of 2018, 240 small C files
   compiled 6 to 21 % slower, and starting containers and programs showed no difference. The kernel for
   Apple silicon had them already. macOS does not tell the VM whether the processor has
   Intel's microcode for the holes of the MDS kind: the kernel clears the buffers anyway, and
   calls that "attempted".

## Proposed

- **Mark what is copied to the Mac from a volume, an image, a container or a machine** as downloaded
  (`com.apple.quarantine`), so that macOS checks an app or a script from there before it runs, as
  for one from a browser. Today it is as with `docker cp`: nothing asks. It would ask for the
  user's own scripts too, which is why it is not simply done.
- **A machine for code that is not trusted,** as one choice when it is made: no folders and no
  ports, instead of two options to know of.

## Not tried

Kubernetes' API and its services from another computer of the network, on Windows. No one from outside the project has
looked at any of this.
