# Settings

Settings are in the app, and all of them in one file, `~/.config/hidecore/config.toml`. The app changes
that file and keeps your comments.

![The settings](../../site/assets/settings.webp)

**When they apply:** those of the app and of updates at once. For the others, press **Apply** at the foot of
the page: hideCore restarts, and asks first if that stops something. After a change in the file, the same in a
terminal is:

```bash
hidecore restart
```

## Processors, memory and disk

| | On a Mac | On Windows | On Linux |
| --- | --- | --- | --- |
| Processors | all | all that WSL has | all |
| Memory | at most half of the Mac's | all that WSL has | no limit |
| Disk | may grow to 64 GiB | may grow to 1 TB | your own disk |

They are limits, not reservations: what is not used is not taken.

```toml
[vm]
cpus = 4
memory = "8 GiB"
disk = "128 GiB"
```

You can raise the disk's at any time, and keep what is in it. It does not shrink: one that is already larger
stays as it is.

On Linux and Windows `cpus` and `memory` limit everything in hideCore together, and `disk` means nothing.

On Windows the file of hideCore's disk grows and does not shrink: deleting images makes room for new ones in it,
and not on `C:`.

What WSL itself may have is in Windows' own file, `%USERPROFILE%\.wslconfig`. It is for all your distributions, and
hideCore does not change it.

`rosetta = false` in the same group turns [Rosetta](processors.md#on-apple-silicon) off.

## Docker

**Docker commands** says whether the `docker` of your terminals goes to hideCore, and changes it. **Docker's
address** copies what tools that know no contexts ask for: see
[those tools](containers.md#tools-that-do-not-know-docker-contexts).

## Other computers

On a Mac and on Linux. **Add** shows the Docker of a server that you reach by SSH: type `ana@server`, or a name from
your `~/.ssh/config`. Once one is added, the sidebar lets you choose whose Docker you see. Its projects, containers,
images, volumes, networks and logs are there as your own are, with the server's name at the top of each page. So is
**Activity**, with what its containers use.

- You can start, stop and delete there, run and pull images, make volumes and networks, and open a shell in a container.
  Every question names the server. What you began goes on when you turn to another computer, and the foot of the
  window tells how it goes.
- What needs files of your computer is not there: folders in a container, builds, compose files, and saving or
  loading images and volumes. For those use `docker --context NAME` in a terminal.
- A port that you publish there is open to whoever reaches the server, unless you put an address before it, as in
  `127.0.0.1:8080`.
- hideCore uses your own `ssh`, with its settings and keys, and keeps none of them. What SSH asks, such as a
  passphrase or a password, you answer in the app. It goes to SSH, and hideCore does not keep it. **Connect in a
  Terminal** has SSH ask there. Without OpenSSH 8.4 or later that is the only way.
- For a server that SSH does not know, compare the fingerprint with the server's own before you choose **Trust This
  Server**. If a server's key has changed, hideCore does not connect.
- If the connection is lost, you see what was there last, and nothing can be changed until it is back.
- Pulling and pushing give the server the login that Docker has on your computer for that registry.
- Your Docker contexts over `ssh://` are listed too. Switch on those that you want in the sidebar.
- **Remove** takes away what you added here, and changes nothing on the server.
- Whoever may use a computer's Docker can do everything on it. Add only servers that are yours to run.

## When nothing uses it

| In the app | `freeze` | What it does |
| --- | --- | --- |
| Stop when empty | `"no-containers"` | Stops when no container runs, and gives the memory back. This is the default |
| Pause too | `"no-traffic"` | Also pauses containers that nothing talks to: no processor, their memory kept |
| Keep running | `"never"` | Never stops |

```toml
[idle]
freeze = "no-containers"
after = "5m"
```

`after` is how long it waits. The next use of Docker wakes it either way. With **Pause too**, jobs inside
containers that run by the clock stand still while it is paused.

**Sleep** does it at once, and asks first if that stops something. **Wake Up** starts it again.

## Names and HTTPS

```toml
[domains]
enabled = true
port = 7080
```

Without `port`, it is 80, or 7080 if that cannot be had. See [names](ports.md#names) and
[local HTTPS](https.md).

## Certificates

hideCore gets and builds images with the certificates that you or your company added to this computer, and
with those that Docker has for single registries, in `~/.docker/certs.d`. It takes new ones when it starts:
Settings and `hidecore status` say when there are some.

**This computer's certificates** in Settings turns both off, and so does this:

```toml
[certificates]
from_computer = false
```

Programs in containers [have their own](troubleshooting.md#certificate-signed-by-unknown-authority).

## Shared folders

The folders that containers may mount. Your list takes the place of the default:

```toml
[shares]
paths = ["~", "/Volumes/Work"]
```

On Windows, write a path between single quotes: `paths = ["~", 'D:\work']`.

See [which folders can be mounted](files.md#which-folders-can-be-mounted).

## Linux machines

The folders that machines see, with `:ro` for only reading, and whether machines sleep.

```toml
[machines]
shares = ["~/Git", "~/Documents:ro"]
sleep = true
```

A [machine](machines.md) can have a choice of its own for both.

## Fast folders

```toml
[hybrid.projects]
"~/Git/shop" = ["node_modules"]
```

See [fast folders](files.md#fast-folders).

## The app

```toml
[app]
terminal = "iTerm"
theme = "system"
login = true
menu_bar = true
```

- `terminal` is where shells open: an app's name on a Mac, a program's on Linux. Without it, the system's
  choice.
- `theme` is `"system"`, `"dark"` or `"light"`.
- `login` starts hideCore when you log in, with its item in the menu bar or the tray and no window.
  With `false`, it starts when you open it, and containers that ran before come back then. On Linux your
  desktop's own list of startup programs can keep the item away and leave Docker as it is.
- `menu_bar` keeps the app in the menu bar, or in the tray, when its window is closed. With `false`,
  closing the window quits the app. Containers go on either way.

## Updates

```toml
[updates]
check = true
```

With `false`, hideCore looks only when you press **Check Now**.

## The configuration file

```bash
hidecore config
```

opens it in your editor, and checks it when you close it. A setting that is not in the file has its default,
so the file has only what you changed.

A mistake in it keeps hideCore from starting, and the app and `hidecore config` say on which line it is. So
does the menu in the menu bar or the tray, in short: a click there opens the window with all of it. The file
has to be UTF-8, as most editors save it.

If you go back to an older version, a setting that only the newer one knows does nothing and stays in the file.
`hidecore status` and Settings name it.
