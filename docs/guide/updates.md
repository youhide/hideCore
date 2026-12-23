# Updates

hideCore asks GitHub every hour whether there is a new version, and tells you in its window. Nothing is
downloaded or changed until you say so. Docker, Linux and the tools in hideCore are updated with it.

## On a Mac, and with an AppImage

1. Press **Download**. Containers go on.
2. Press **Update and Reopen**. It says which containers stop, and asks.
3. hideCore closes, takes the new version and opens again.

Docker then starts the containers that have a restart policy, such as `restart: unless-stopped`. The others
stay stopped. Images, volumes and settings stay as they are.

hideCore has to be in a folder that you can write to: Applications on a Mac, not the downloaded image. If it
cannot replace itself, it says why and opens the page of the release.

This is the same if you installed it with Homebrew.

## On Windows

hideCore for Windows does not look for new versions yet. See the
[releases](https://github.com/youhide/hideCore/releases) now and then, and open the new installer as you did
[the first](install.md#on-windows). It takes the place of the old version.

It stops hideCore and everything in it for that time, which is some seconds, and starts it again if it ran. Docker
then starts the containers that have a restart policy. Images, volumes and settings stay as they are.

## With a .deb or an .rpm

The app tells you, and **Get It** opens the page of the release. [Download the package](install.md) and
install it as you did the first. Containers go on meanwhile. To change to the new version:

```bash
hidecore start
```

That stops them once, and Docker starts again those with a restart policy.

## Look now, or not at all

Settings, **Updates**, has **Check Now** and the switch.
