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

**Where they are:**

| Section | What is in it |
| --- | --- |
| **General** | The theme, starting at login, the menu bar or the tray, which terminal opens, the file, and help |
| **Resources** | Processors, memory and disk, what happens when nothing uses hideCore, and serial ports |
| **Docker** | Where the `docker` command goes, and Docker's address |
| **Network** | Names for containers, and certificates |
| **Shared folders** | What containers may mount, and fast folders |
| **Linux machines** | Their folders and their sleep, and windows of Linux programs |
| **Kubernetes** | Turning the cluster on and off |
| **Other computers** | The Docker of a server beside your own |
| **Notifications** | What you are told of, and the sound |
| **Updates** | Looking for a new version |

A search looks in all of them at once. A section that your system has no use for is not there.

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

On a Mac there are two disks, one for Docker and one for Linux machines, and `disk` is what each may grow to.

You can raise the disk's at any time, and keep what is in it. It does not shrink: one that is already larger
stays as it is.

On Linux and Windows `cpus` and `memory` limit everything in hideCore together, and `disk` means nothing.

On Windows the file of hideCore's disk grows and does not shrink by itself: deleting images makes room for new
ones in it, and not on `C:`. **Disk space** says how much that is, and
[gives that room back](images-volumes.md#get-the-space-back). `hidecore compact` does the same in a terminal.

What WSL itself may have is in Windows' own file, `%USERPROFILE%\.wslconfig`. It is for all your distributions, and
hideCore does not change it.

`rosetta = false` in the same group turns [Rosetta](processors.md#on-apple-silicon) off.

## Docker

**Docker commands** says whether the `docker` of your terminals goes to hideCore, and changes it. **Docker's
address** copies what tools that know no contexts ask for: see
[those tools](containers.md#tools-that-do-not-know-docker-contexts).

## Other computers

**Add…** shows the Docker of a server that you reach by SSH beside your own: see
[Docker on another computer](other-computers.md). Your Docker contexts over `ssh://` are listed there too. Switch on
those that you want in the sidebar.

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

## Windows of Linux programs

On Linux and on a Mac, machines that may and containers that are given the way
[open windows on your desktop](machines.md#open-a-window-from-it). **Linux programs open windows here** in Settings is
for all of them. On Linux it is on. On a Mac it is off until you turn it on:

```toml
[desktop]
windows = true
```

On a Linux desktop that cannot keep a program to its windows there are none. This allows them all the same, and such a
program may then also see your screen, and type as you:

```toml
[desktop]
without_limits = true
```

## Boards and serial adapters

On a Mac, **Give serial ports to Linux** lets [boards and serial adapters](devices.md) go to containers and machines. It
is for serial ports only, and for no other USB devices:

```toml
[usb]
enabled = true
given = ["usb-FTDI_FT232R_USB_UART_A5069RR4-if00"]
```

`given` are the IDs of those that go to Linux whenever they are plugged in. **Serial Ports** writes them there, and
`hidecore device list` says them.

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

## Notifications

hideCore notifies you, as your system does for any app, of what happens while you look at something else:

- a container that ended with an error, by itself. Not one that you stopped, one that you follow in a
  terminal as with `docker run`, or a pod of Kubernetes. One that falls again and again is told of once.
- this computer's disk, when it is nearly full, and on a Mac and on Windows also when Docker is paused
  because it is full.
- Docker, when it ended by itself or could not start.
- a new version, once.
- something that took ten seconds or more, such as an image that was pulled or a machine that was made.

A click opens what it is about: for a container, its logs. Many at once become one that counts them.

Each kind has its switch in Settings, **Notifications**, and so has the sound. In the file all are on until you turn them off:

```toml
[notifications]
containers = true
disk = true
engine = true
updates = true
tasks = true
sound = true
```

**Send Test Notification** sends one at once. If you see none, your system holds them back: on a Mac, look at
**System Settings, Notifications, hideCore**. macOS asks whether hideCore may send any when it sends the first.

The app sends them, so they come while it is open, or in the menu bar or the tray. After you quit it there are
none, also while containers go on.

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
