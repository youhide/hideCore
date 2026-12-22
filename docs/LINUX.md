# hideCore on Linux

Docker without a VM and without root: it runs in a box of the user's own namespaces
([ADR 0028](adr/0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md)). This is the
first piece of [M7](ROADMAP.md): there are no packages yet, and no Linux machines.

## What the computer needs

| | |
| --- | --- |
| Linux 5.11 or later, with version 2 of the kernel's cgroups | Every current distribution has them. |
| systemd, for the user | hideCore is a service of the user's: `hidecore.service`. |
| `newuidmap` and `newgidmap` | The package `uidmap` on Debian and Ubuntu, `shadow-utils` on Fedora. |
| IDs in `/etc/subuid` and `/etc/subgid` | Most systems give a new user 65,536 of each. |
| `pasta` | The package `passt`, unless it is in hideCore's own folder. |

On Ubuntu, AppArmor keeps programs it does not know from making namespaces. Its profile for
hideCore names the folder that hideCore is in:

```bash
sed "s|/usr/lib/hidecore|$HOME/hideCore|" packaging/linux/apparmor-hidecore | sudo tee /etc/apparmor.d/hidecore
```

```bash
sudo apparmor_parser -r /etc/apparmor.d/hidecore
```

## Building and running it

The guest's base image comes from [`guest/`](../guest/README.md), the same as for the Mac.

```bash
scripts/bundle-linux.sh guest/out/x86_64 ~/hideCore
```

```bash
~/hideCore/bin/hidecore start
```

`hidecore start` also makes the Docker context `hidecore`. An installed Docker stays as it is.
`~/hideCore/bin/hidecore-ui` is the app.

## What is different from the Mac

- Containers see the home folder, `/tmp`, `/mnt`, `/media` and `/run/media`. `[shares]` in
  `config.toml` says otherwise.
- `[vm]` limits the engine as a whole: `memory` and `cpus` are the most that everything in it
  may use together, and without them there is no limit. `disk` means nothing here.
- Names are on port 7080, and a container cannot publish a port below 1024, unless the computer
  lets users have those (`net.ipv4.ip_unprivileged_port_start`).
- A port that Docker chooses by itself (`-p 80`, `-P`) is from 20000 to 32767. Docker's
  usual ones are among those that Linux gives outgoing connections, and from inside the box it
  cannot see which of them are taken.
- It ends when the user logs out. `loginctl enable-linger` keeps it.
- What containers write as root belongs to the user. What they write as another user belongs to
  one of the IDs in `/etc/subuid`, which `hidecore delete` knows how to remove.

## Checking it

`scripts/check-box.sh` tries on a running hideCore what
[SECURITY.md](SECURITY.md#on-linux) promises, and 3,000 connections at once.
