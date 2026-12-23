# 0031. On Linux a machine has IDs of its own, and the user's only with a folder

- **Status:** Accepted, with the password asked for once. Built.
- **Date:** 2026-12-22

## Context

On a Mac every Linux machine has 1,048,576 user IDs that nobody else in the VM
has ([ADR 0023](0023-linux-machines.md)). On Linux the VM is a box of the user's
namespaces ([ADR 0028](0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md)),
and the box has what `/etc/subuid` gives the user: 65,536 IDs as systems come,
and the user's own. Docker needs all of them for its containers.

Two more things differ from the VM. An ID-mapped mount of the user's disk needs
root on the computer, so a machine's files have on the disk the IDs that it runs
with. And the root of the box is the user outside.

A machine is kept from the rest by what it cannot see: other mounts, other
processes. The IDs are what is left when that fails.

### What was tried

Fresh Ubuntu 26.04 (kernel 7.0) and Fedora 45 (7.2, SELinux enforcing) in QEMU,
the same answers on both. A script, not hideCore's launcher, made the box and in
it a machine with user, mount, PID, IPC, network, UTS and cgroup namespaces. Then
the failure was handed to it: the box's root folder as an open descriptor, the
kind of leak that has let programs out of containers before. With that
descriptor, in the machine:

| | Root, IDs shared with the box | Root, IDs of its own | The user in a machine with IDs of its own and the user's ID |
|---|---|---|---|
| Reads a file of Docker's, mode 600 | **yes** | no | **yes** |
| Reads the user's file, mode 600 | **yes** | no | **yes** |
| Writes into the user's home | **yes** | no | **yes** |
| Changes a process of the box | **yes** | no | **yes** |
| Reads a process's environment in the box | no | no | no |
| Reads a file of a machine with other IDs | no | no | no |
| Writes into a folder it is given, as the user | not tried | no | yes |

Files that everyone may read stay readable to all three. Two ranges for one user,
in `/etc/subuid` and through `newuidmap`, work on both systems.

Not tried: a machine with systemd in such a range, its files unpacked there, and
hideCore's launcher.

## Decision

1. **Every machine has 65,536 IDs of its own,** none of them Docker's or another
   machine's. It is what a distribution expects. It is less than on a Mac:
   rootless containers inside a machine, which want as many again, have to do
   with fewer.
2. **They come from a second range in `/etc/subuid` and `/etc/subgid`,** of
   4,194,304 IDs: 64 machines. Only root can write it, so the first machine asks
   for it through polkit, with `usermod --add-subuids`, above every range that is
   there. **It asks once** for a user on a computer: the range stays through
   updates and serves every later machine. Only who said no is asked again, when
   they next make a machine. Where nobody can ask, the command is shown.
3. **The box gets the range when it starts.** With the first machine it has to
   start again, which stops containers: said before, and done only then.
   **Which ranges the data belongs to is written down beside it,** in
   `~/.hidecore/ids.json`, at the first start: the containers' and the machines', of
   users and of groups. From then on neither the order of the lines in `/etc/subuid`
   nor what is added there changes them. Without the note the containers have the
   largest range, the last among equals, as hideCore 0.1 chose. It is written before
   a range for machines is asked for, which would be the largest. If a noted range is
   no longer given to the user, the box does not start, and says how to give it back:
   with another one, every file would be somebody else's. The machines' may change
   only as long as there is no machine. Once the ranges are not
   those that 0.1 would choose, the data's format is 2 (ADR 0022), and 0.1 leaves
   it alone.
4. **The user's own ID is in a machine only if it is given a folder,** as the
   machine's user. There is no other way to write there as the user without root.
   Whoever is root in such a machine can become that user. So a machine that was
   given a folder is kept from the user's other files by what it cannot see, and
   by nothing else; one without folders is kept from them by its IDs too.
5. **That is said where folders are given,** in the app and by `hidecore machine
   create`: a machine for programs one does not trust gets none.
6. **There is no second way without the range.** Without it, no machines.
7. **A machine's files belong to its own IDs on the disk.** The agent, which has
   all IDs of the box, gives each file its owner as it copies or unpacks it, and
   its set-user bits and capabilities after that. An export has to translate them
   back, so that the archive has the distribution's IDs and fits a Mac.
8. **The files of a machine's user follow whom that user is.** Given its first
   folder, or none any more, a machine has them change owner before it starts
   next. One that was interrupted is done again.
9. **The machine's own home is `/home/NAME.machine`.** The user's home on the
   computer is at `/home/NAME`, where the machine sees it if it is given it, and one
   home for two systems is what ADR 0023 rules out.

*Considered:*

- *One range, shared by all machines and Docker.* No password, no range. The first
  column is what it means: one leak, and root in any machine is the user.
- *Part of Docker's range.* Images with files of high IDs then fail to unpack.
- *The first range for the containers, by its place in the file.* No note, but who
  sorts or edits that file moves every container's files to other IDs, and so would
  the update from 0.1 with two ranges.
- *The range at install time.* A package does not know who will use hideCore.
- *The given folders served by the agent over FUSE, as the user,* so that the
  user's ID is never in a machine. It would close the third column. A user
  namespace may mount FUSE, but not use its passthrough, which lets the kernel
  read and write the file itself: that asks for `CAP_SYS_ADMIN` on the computer
  and not in the box (`fuse_backing_open`, in 7.0 and in 7.2). So everything
  that is read or written in those folders would go through the agent, on top of
  each lookup, and those are the folders people build in. Not measured, since the
  fast way is closed. It can come later, as a choice for one folder, without
  changing the rest.

## How it is kept

- `crates/hidecore-guest/tests/escape.rs` makes a box and machines in it with the
  maps and the namespaces that the launcher uses, from the same functions, and
  hands each machine the box's root folder and a process of the box. With a third
  machine that has the box's IDs, as hideCore makes none, it sees first that the
  attack works. CI runs it as root at every change.
- `scripts/check-machine.sh` does it to two machines of a hideCore that runs: a
  process with a machine's IDs and every right they give, before the computer's own
  files and processes.

What they found with hideCore's launcher, on Ubuntu 26.04 (kernel 7.0) and on
Fedora 45 (7.2, SELinux enforcing), is the table above: the second column for a
machine without folders, the third for one with.

There Ubuntu, Debian, Fedora, Arch and Alpine were made as machines, Fedora only on
Ubuntu and Arch only on Fedora. systemd says `running` in each that has it, with its
units and the user's. Ports, `ssh`, commands on the computer, a restart from inside,
sleep, return after hideCore starts again, the change of folders and the deletion of
all data work. On Ubuntu the commands, the restart, the return and the deletion were
tried with its AppArmor restriction on.

Not tried: a real computer, arm64, the password's own window (polkit was told to
say yes: its text agent fails in these VMs, whatever it is asked), and a machine
with so many files that the change of owner takes long.

## Consequences

- The default of ADR 0023, the home folder with writing, is the third column. A
  machine that can write to the home can already change what the user's next
  shell runs, so the ID adds little to that. For a machine given one project
  folder it adds more, and the text has to say it.
- On a Mac the agent knows which machine a program is of by its range of IDs as
  well as by the socket it came to. For the user in two machines with folders the
  ID is the same, so on Linux the socket alone has to do.
- `hidecore delete` and the removal of a machine have to work with the second
  range, as they do with the first.
- A file that a machine's user gave the set-user bit becomes the computer's user's,
  with its bit, when the machine gets its first folder. So `~/.hidecore` is closed
  to every other user of the computer (0700), from its creation on and at each start.
- In 0.1 a range longer than 65,536 was the containers' as a whole. Now what is left
  of it is for machines. An image with files of IDs above 65,535, unpacked before,
  then shares those with a machine.
- The range stays in `/etc/subuid` when hideCore goes: it may be somebody's by
  then, and only root may take it away.
- 64 machines are the most. Another range can be asked for the same way.
