# 0035. hideCore starts at login, unless told not to

- Status: Accepted
- Date: 2026-12-23

## Context

The engine starts at login already: on a Mac it is a launch agent (ADR 0013), on Linux a
service of the user's (ADR 0028). Two things are missing. The app does not come with it, so
its item in the menu bar or the tray is not there until the user opens hideCore. And who
does not want hideCore at login has no setting for it: `hidecore stop` keeps it away, but only
until the app opens again.

On a Mac an agent's file is inside the signed app, with `RunAtLoad`: it cannot be changed, and
registering the agent starts it at once. The agent of a user who wants no start at login has
to be registered all the same, to run at all.

## Decision

`[app] login` in `config.toml`, **Start at login** in Settings, on unless the user says
otherwise. It covers the engine and the app's item together.

**On a Mac the daemon decides.** launchd starts it at every login, and it has to tell that from a
start that somebody asked for:

1. `hidecore start` leaves a note, `~/.hidecore/run/asked`, before it registers the agent. The
   daemon leaves it too, once it goes on, and takes it away when it ends as it should: at
   `hidecore stop`, and at the end of a login.
2. A daemon that launchd started and that finds no note is at a login. With `login = false` it
   ends there, with success, and launchd leaves it at that. Otherwise it goes on, and opens the
   app with `--at-login`: behind everything, without a window or an icon in the Dock.
3. After a crash the note is still there: the daemon goes on whatever the setting is, and
   does not open an app that the user quit.

With the item in the menu bar turned off, the app does not open at login: nobody would see it.

**On Linux** systemd and the desktop decide: the service is enabled or not, and the app has a file
in the desktop's autostart folder. The daemon keeps both to the setting. It looks when it starts
and whenever `config.toml` changes, whoever changes it, and nothing that runs is stopped.

1. `hidecore start` starts the service and leaves it to it whether it is enabled. `hidecore stop`
   disables it and takes the file away, or the app would come at login and start what was stopped.
2. The file, `io.github.youhide.hidecore.desktop`, opens the app with `--at-login`. It names the
   package's program, or the copy that an AppImage keeps in `~/.hidecore/app`, whose path stays the
   same. Once the program is gone, desktops pass over it (`TryExec`).
3. A file that the user changed, as their desktop does to turn it off, is theirs: it is neither
   written nor deleted. One that they deleted stays away until the setting goes off and on again.
4. At login the app waits for the daemon and for a tray, a minute at most, and then has its item
   there and no window: on Wayland none can be hidden, so there is none before somebody asks for it.
   Without a tray, as in GNOME without an extension, it ends. So it does if the tray goes before a
   window was opened, if another hideCore is open, and if the setting or its item is off.

**On Windows** the app decides, as nothing else starts the daemon there (ADR 0033). The entry is a
value in the user's own `Run` key, with the installed app's full path and `--at-login`.

1. The daemon keeps it to the setting, as on Linux: at its start and whenever `config.toml` changes.
   `hidecore stop` takes it away, and so does removing hideCore. Only an installed hideCore writes one,
   never a build that Cargo made.
2. At login the app starts the daemon, waits for it and has its item in the tray, without a
   window. With the item turned off it starts the daemon all the same, and ends.
3. A value that the user changed or deleted is theirs, as the file is on Linux.

## Alternatives considered

- **The app as a login item of its own** (`SMAppService.mainApp`): macOS opens it as if the user
  did, with its window, and lists it in Login Items beside the engine.
- **A second agent, without `RunAtLoad`:** two agents for one daemon, and the user would have to
  allow each.
- **Unregistering the agent** when the setting goes off: that stops the engine and all
  containers at that moment.

- **On Linux, the daemon ends at login as on a Mac,** with the service always enabled: what
  `systemctl` and the desktop list would not be what happens, and `systemctl --user start` would do
  nothing with the setting off.
- **On Linux, a file for all users in `/etc/xdg/autostart`:** the app would begin for each of them,
  whether they use hideCore or not, and an AppImage has no such place.

## Consequences

- With the setting off, containers that ran before a restart come back when the app opens, not
  before.
- On a Mac, after a power cut the note is still there, and hideCore starts once at the next login even with
  the setting off.
- hideCore stays in System Settings, Login Items, with the setting off: macOS lists what may
  start, not what does.
- On Linux a change of `config.toml` counts while the engine runs, and otherwise from the next
  start on.
- On Linux an app that came at login looks for new versions once its window was opened.
