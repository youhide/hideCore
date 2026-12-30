# When something fails

Begin with this. It says whether hideCore runs, what is wrong with a port or a certificate, and which engine
your Docker commands use:

```bash
hidecore status
```

## command not found: docker

Open a new terminal: those that were open before hideCore's first start do not know the command yet. In tmux
that is a new server: `tmux kill-server` ends the old one, with all that runs in it.

If a new terminal does not know it either, open hideCore's Welcome page. It says so when terminals find no
docker command, and **Add It to Terminals** writes the line that is missing in your shell's startup file. hideCore
writes it by itself only once: something may have taken it out since, as when that file comes back from a repository
of your own. For a shell other than zsh, bash and fish, add it yourself:

```bash
export PATH="$PATH:$HOME/.hidecore/bin"
```

On Windows, a new terminal also has to come from a window that was opened after the installation. If in doubt, log out
and in again.

## Docker says it cannot connect

- **Is it hideCore that Docker asks?** **Settings**, **Docker** says so, and **Use hideCore** changes it. In a
  terminal, `docker context ls` marks the engine in use, and `docker context use hidecore` chooses hideCore.
- **Is `DOCKER_HOST` set?** Then Docker ignores the context. `unset DOCKER_HOST`, and take it out of your
  shell's settings.
- **Does hideCore run?** Open the app, or run `hidecore start`: it starts, or says why it cannot.

## docker pull says "error getting credentials"

Another engine kept registry passwords with a program of its own. It took the program along when it was
removed, and left its name in Docker's settings: even public images fail. hideCore brings what is missing,
on a Mac since 0.4.0 and on Linux since 0.5.0, so update it and open a new terminal.

If the message stays, the `docker` in your terminal is not the one that hideCore brings, or the settings name
another program. Take the line with `"credsStore"` out of `~/.docker/config.json`, and log in again to the
registries that you use.

## docker login says "no keyring is open here"

Docker's settings ask for the desktop's keyring, and this session has none, as over `ssh`. Log in from the
desktop, or take the line with `"credsStore"` out of `~/.docker/config.json`: Docker then keeps the password in
that file.

## A registry's password is in config.json

Look for a line with `"auth"` in `~/.docker/config.json`. Up to 0.5.0, `docker login` could write the password there
after hideCore was turned off with `hidecore leave`, or removed, and turned on again. From 0.5.1 on it goes to the
keychain or the keyring. One that is in the file stays there until you log out and in again:

```bash
docker logout REGISTRY
docker login REGISTRY
```

## My containers or images are gone

You are probably looking at another engine. Each has its own. See `docker context ls`, and
[how to run both](moving.md#run-both).

## Certificate signed by unknown authority

Your network opens encrypted connections on their way, as many companies' do, or your registry has a
certificate that not everybody knows.

**When Docker gets an image or builds one:** add the certificate to your computer, and then restart hideCore.

- On a Mac: open it in Keychain Access, and under **Trust** choose **Always Trust**.
- On Debian and Ubuntu: copy it to `/usr/local/share/ca-certificates/`, with a name that ends in `.crt`, and
  run `sudo update-ca-certificates`.
- On Fedora: copy it to `/etc/pki/ca-trust/source/anchors/`, and run `sudo update-ca-trust`.
- On Windows: open it, press **Install Certificate**, and put it in **Trusted Root Certification Authorities**.
- For one registry only: save it as `~/.docker/certs.d/registry.example.com:5000/ca.crt`, with your
  registry's name.

```bash
hidecore restart
```

`hidecore status` names the certificates that count.

**When a program in a container says it,** or a `RUN` in a build: containers have only the certificates of
their image. In a Dockerfile from Debian or Ubuntu:

```dockerfile
COPY company.crt /usr/local/share/ca-certificates/
RUN apt-get update && apt-get install -y ca-certificates && update-ca-certificates
```

## No space left on device

On a Mac hideCore's disk is full. Delete [what nothing uses](images-volumes.md#delete-them), or raise
**Disk** in Settings and press **Apply**: what is there stays.

If it is a Linux machine that says so, its disk is another one, for all machines: delete
[snapshots](machines.md#keep-it-as-it-is-now-and-go-back) or machines, or raise **Disk** too.

## "Some Linux machines may be missing"

On a Mac Linux machines have a disk of their own, `machines.img` in `~/.hidecore`, and hideCore could not open it.
It says why, and changes nothing on it. Docker goes on, and so do machines on the other disk.

Stop hideCore and start it again. If the message stays, stop it, keep a copy of `machines.img` somewhere else, and
[open an issue](https://github.com/youhide/hideCore/issues) with what `hidecore logs --vm` says.

## "This computer's disk has less than 3 GB left"

hideCore's disk grows on your computer's. Make room before that one is full: delete
[what nothing uses](images-volumes.md#delete-them), or files of your own.

On a Mac and on Windows, with next to no room left, containers and machines stand still, so that they lose nothing.
They go on by themselves once there is room: 1 GB on a Mac, 2 GB on Windows. Until then `docker` answers with the
reason, so free the space outside hideCore.

If other programs fill the drive to the end, Windows takes hideCore's disk away, and hideCore then says that WSL
cannot open it. Free some space on that drive and restart the computer. `wsl --shutdown` in a terminal does it too, and ends all that runs in WSL,
your other distributions included.

## hideCore does not start

- **On a Mac it asks to be allowed.** In System Settings, General, Login Items, allow hideCore. Then start it
  again.
- **A mistake in the settings.** The app and `hidecore status` name the line and what is wrong with it.
  `hidecore config` opens the file.
- **On Windows, WSL is missing or too old.** hideCore says which. `wsl --install --no-distribution`, in a terminal as
  administrator, installs it, and the computer has to restart. `wsl --update` brings a newer one.
- **On Linux, a problem with namespaces or IDs.** See [what Linux needs](install.md#what-linux-needs). On
  Ubuntu an AppImage needs the password it asks for once.
- **Something else.** `hidecore logs` has the reason, near the end. `hidecore logs --vm` has what Linux and
  Docker said.

## On Linux hideCore does not start again after a crash

`hidecore start` says "Job for hidecore.service failed", and `systemctl --user status hidecore` says "Device or
resource busy". This happened up to version 0.4.0, if a Linux machine ran at the time of the crash and your
systemd is older than 258 (`systemctl --version`). Your containers, volumes and machines are still there.

[Update hideCore](updates.md) and start it again: since 0.4.1 `hidecore start` frees itself, and the next crash
does not hold it.

If you cannot update now, this frees it too:

```bash
systemctl --user stop hidecore
sudo find /sys/fs/cgroup/user.slice/user-$(id -u).slice/user@$(id -u).service/app.slice/hidecore.service/box -depth -type d -exec rmdir {} +
systemctl --user reset-failed hidecore
hidecore start
```

The second line removes what the machine left with the system's process groups. It removes only empty ones, so it
ends no program and deletes none of your files.

## A container hangs when it starts

On a Mac, look for a question from macOS on the screen: it asks before hideCore reads a folder on another
disk, or in Documents, Desktop or Downloads. The container waits for the answer. macOS shows one such
question at a time, so one from another app can be in front.

If you said no, allow it in System Settings, Privacy & Security, Files and Folders.

## A container says "exec format error"

Its image is for another processor. `docker image inspect --format '{{.Architecture}}' IMAGE` says for which.

- `amd64` or `arm64`: both run on every computer, but on a Linux older than 6.7 that takes one package. See
  [images for another processor](processors.md).
- `arm`, `s390x`, `riscv64` and the like: hideCore does not run it. Look for an image for `amd64` or
  `arm64`.

## A script is there, and "no such file or directory"

`exec /run.sh: no such file or directory` for a file that is there: it has Windows' line endings, and Linux
takes their extra character for a part of the name `sh`. Git for Windows puts them in when it checks a project
out. For the same reason `git status` in a container may say that every file has changed. This line in the
project's `.gitattributes` keeps Linux' endings on every computer:

```text
* text=auto eol=lf
```

Then check the project out again, on Windows. This throws away what you have not committed, so commit first:

```powershell
git rm --cached -r . -q
git reset --hard
```

## A mounted folder is empty, or not found

- The folder may not be [shared](files.md#which-folders-can-be-mounted). Add it in Settings. On Windows only your user
  folder is, to begin with: nothing on `D:`.
- It may be a [fast folder](files.md#fast-folders): containers have their own copy.

## "Permission denied" in a project from a WSL distribution

A container may read the project's files on a Windows drive, and not write them, not even as `root`. `ls -l` in it
shows them as `nobody`'s.

The files have a Linux owner, which another WSL distribution gave them: its `/etc/wsl.conf` has the option `metadata`,
and what it writes into files counts for all distributions. Let everybody write them, in that distribution:

```bash
chmod -R a+rwX /mnt/c/Users/you/project
```

Files that are made there later need it again. In a distribution without the option, `chmod` says nothing and changes
nothing.

## A port does not answer

- `hidecore status` says if another program has it, or if Linux keeps it from you.
- Does the server in the container listen on `127.0.0.1`? Then nothing outside the container reaches it. Tell
  it to listen on `0.0.0.0`.

**On Linux, if it answered before and stopped when many connected at once:** see `hidecore status`. It says
so when your system lets a program open too few files for that. Start the container again, and raise the
limit in your system's settings.

## A name does not open

- On Linux the address ends in `:7080`. The app shows the right one.
- Safari does not find the names before macOS 26. Use another browser there.
- A page of hideCore's that lists ports means that it cannot tell which one has the pages.
  [Say which](ports.md#say-which-port-has-the-pages).
- `http://hidecore.localhost` lists the names there are now.

## The browser does not reload when I save

The watcher in the container has to look at the mounted folder, and not at a copy in the image. Check with
`docker inspect` or in the app, under **Mounts**, that your folder is there.

On Windows, see also [what watchers do not hear](files.md#reload-on-save).

## It is slow on Windows

See [projects on Windows](files.md#projects-on-windows).

## My containers stopped on Linux when I logged out

hideCore ends with your session. `loginctl enable-linger` keeps it.

## It takes too much memory

`hidecore status --memory` and **Activity** say who holds it. On a Mac, memory that containers have used goes
back when hideCore sleeps: stop the containers you do not need. A [limit](settings.md#processors-memory-and-disk)
helps, too.

## Tell us

If none of this helps, [open an issue](https://github.com/youhide/hideCore/issues) with what you did, what
happened, your system's version and the last lines of `hidecore logs`. Read them first, and take out what is
private.
