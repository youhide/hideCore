# Remove hideCore

First decide about your containers, images, volumes and machines. Removing the program leaves them in
`~/.hidecore`, and a hideCore that you install later finds them again.

## Delete the data

Only if you do not want it any more. This cannot be undone:

```bash
hidecore delete
```

It says what goes, and asks you to type `delete`. Do it before you remove the program. Your settings stay in
`~/.config/hidecore`.

## Remove the program

**On a Mac, with Homebrew:**

```bash
brew uninstall --cask hidecore
```

**On a Mac, from the download:** run this, then move hideCore to the Trash.

```bash
/Applications/hideCore.app/Contents/MacOS/hidecore leave
```

**On Windows:** in Settings, **Apps**, **Installed apps**, find hideCore and choose **Uninstall**. It stops what
runs in it, and says that your data stays.

**On Debian and Ubuntu:**

```bash
sudo apt remove hidecore
```

**On Fedora:**

```bash
sudo dnf remove hidecore
```

**With an AppImage:** run this, then delete the file.

```bash
~/.hidecore/bin/hidecore leave
```

## The data on Windows

Containers, images and volumes are in a WSL distribution of hideCore's own, which stays when the program goes.
`hidecore delete` deletes it. If the program is gone already, the command below does, with all that is in it, and
that cannot be undone. Look at the name before you press Enter: your other distributions are in the same list.

```powershell
wsl --unregister hidecore
```

## What goes and what stays

| | |
| --- | --- |
| hideCore's Docker context, and its links to Compose and buildx | Go. Docker commands use the engine they used before |
| The line for hideCore's `docker` in your shell's startup file. On Windows, its folders in your `PATH` | Goes |
| Containers, images, volumes and machines, in `~/.hidecore` | Stay, unless you ran `hidecore delete` |
| On Windows, containers, images and volumes, in the distribution `hidecore` | Stay, unless you ran `hidecore delete` or [unregistered it](#the-data-on-windows) |
| On Linux, the user IDs set aside for machines | Stay: a line each in `/etc/subuid` and `/etc/subgid`. Take them out only after `hidecore delete` |
| The Kubernetes cluster, if you turned it on | Stays with the other data, unless you ran `hidecore delete`. It goes out of `~/.kube/config` |
| On Linux with an AppImage, the files that Kubernetes asked for | Stay, and do no harm: `/etc/systemd/system/user@.service.d/hidecore.conf` and `/etc/modprobe.d/hidecore.conf`. The packages remove them |
| Settings, in `~/.config/hidecore` | Stay. Delete the folder if you like |
| The line for `ssh` in `~/.ssh/config`, if you added it | Stays. It does no harm. You can delete it |
| With an AppImage on Ubuntu, a file in `/etc/apparmor.d` | Stays: `hidecore-` and your user ID |

Other Docker engines and what is in them are never touched.
