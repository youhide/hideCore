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

- **Is it hideCore that Docker asks?** `docker context ls` marks the engine in use. Choose hideCore with
  `docker context use hidecore`.
- **Is `DOCKER_HOST` set?** Then Docker ignores the context. `unset DOCKER_HOST`, and take it out of your
  shell's settings.
- **Does hideCore run?** `hidecore start` starts it, or says why it cannot.

## docker pull says "error getting credentials"

Another engine that was on your Mac kept registry passwords with a program of its own. It took the program
along when it was removed, and left its name in Docker's settings. hideCore 0.3.0 and earlier bring none, and
even public images fail. With [Homebrew](https://brew.sh):

```bash
brew install docker-credential-helper
```

If the message names `docker-credential-desktop`, open `~/.docker/config.json` as well, and change
`"credsStore": "desktop"` to `"credsStore": "osxkeychain"`.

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
hidecore stop && hidecore start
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

## hideCore does not start

- **On a Mac it asks to be allowed.** In System Settings, General, Login Items, allow hideCore. Then start it
  again.
- **A mistake in the settings.** `hidecore config` opens the file and says what is wrong with it.
- **On Windows, WSL is missing or too old.** hideCore says which. `wsl --install --no-distribution`, in a terminal as
  administrator, installs it, and the computer has to restart. `wsl --update` brings a newer one.
- **On Linux, a problem with namespaces or IDs.** See [what Linux needs](install.md#what-linux-needs). On
  Ubuntu an AppImage needs the password it asks for once.
- **Something else.** `hidecore logs` has the reason, near the end. `hidecore logs --vm` has what Linux and
  Docker said.

## A container hangs when it starts

On a Mac, look for a question from macOS on the screen: it asks before hideCore reads a folder on another
disk, or in Documents, Desktop or Downloads. The container waits for the answer. macOS shows one such
question at a time, so one from another app can be in front.

If you said no, allow it in System Settings, Privacy & Security, Files and Folders.

## A container says "exec format error"

Its image is for another processor, and your Linux is older than 6.7. One package helps: see
[images for another processor](processors.md).

## A mounted folder is empty, or not found

- The folder may not be [shared](files.md#which-folders-can-be-mounted). Add it in Settings. On Windows only your user
  folder is, to begin with: nothing on `D:`.
- It may be a [fast folder](files.md#fast-folders): containers have their own copy.

## A port does not answer

- `hidecore status` says if another program has it, or if Linux keeps it from you.
- Does the server in the container listen on `127.0.0.1`? Then nothing outside the container reaches it. Tell
  it to listen on `0.0.0.0`.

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
