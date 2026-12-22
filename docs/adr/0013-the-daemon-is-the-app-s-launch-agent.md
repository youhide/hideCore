# 0013. The daemon is the app's launch agent, through SMAppService

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

`hidecored` must run whenever the user may need Docker: after login, and
again after a crash, without a terminal open
([ADR 0006](0006-per-user-daemon-and-helper.md)). On macOS that is a launch
agent.

The first `hidecore start` wrote its own agent file into
`~/Library/LaunchAgents` and loaded it with `launchctl bootstrap`. On the
Intel Mac, where the repository lives on an external disk, the daemon never
ran: `dyld` waited forever opening the binary. Started from the internal
disk it ran, but the first container mounting a folder from the external
disk waited forever too, in Virtualization.framework's file server. Run from
a terminal, the same daemon reads the same folders: it inherits the
terminal's permissions.

macOS protects other disks, and folders such as Documents and Desktop, with
per-app permissions (TCC). It asks the user in the name of the app
responsible for the process that reaches them. A launch agent loaded by
`launchctl` has no app behind it, so there is no one to ask in the name of,
and the request waits.

## Decision

The launch agent's file ships inside the app bundle
(`Contents/Library/LaunchAgents/io.github.youhide.hidecore.daemon.plist`,
running `Contents/MacOS/hidecored` through `BundleProgram`), and the app's
own `hidecore` registers it with ServiceManagement's `SMAppService` (macOS
13, hideCore's minimum). launchd then treats hideCore.app as responsible for
the daemon: it shows in System Settings, Login Items, under hideCore's name,
and permissions are asked for and remembered in hideCore's name.

- `hidecore start` registers the agent (launchd starts it now and at every
  login) and boots the VM; `hidecore stop` unregisters it, so a stopped
  hideCore stays stopped until the next `start`.
- Only an app whose signature lasts has the agent. macOS ties an agent to its
  signature, and an ad hoc one is new with every build. The app that
  `scripts/bundle.sh` builds from a local build has no agent file: its
  `hidecore start` runs the daemon itself, `hidecore stop` ends it, and it
  does not come back at login.
- The daemon writes its own log (`~/.hidecore/logs/hidecored.log`) when it
  has no terminal: the bundle's agent file cannot name a home folder.

## Alternatives considered

- **`launchctl` and an agent file in `~/Library/LaunchAgents`:** what
  failed above; it also leaves a file behind that no app owns.
- **Full Disk Access for the daemon:** a heavier permission than any folder
  needs, granted by hand in System Settings, and tied to the binary's
  signature, so every development build would need it again.
- **Sharing only the home folder:** leaves projects on other disks, and
  tools' temporary folders, out.

## Consequences

- `hidecore` must be the copy inside hideCore.app to start the daemon. The
  Homebrew cask links it from the app; whether `SMAppService` finds the
  bundle through that link is checked when the cask exists (M3). *It does: see
  the trial of 22 December 2026 in
  [ADR 0022](0022-the-app-replaces-itself-whole.md).*
- Starting the daemon from the external disk works through `SMAppService`.
  The first container that mounts a folder there waits while macOS asks
  the user to let hideCore read the disk; once allowed, macOS remembers it,
  and the next container mounting the same folder started in 0.7 s. The
  app's onboarding (M4) should explain that question before it appears.
- launchd keeps the signature of the daemon it registered and refuses to
  run another (`EX_CONFIG`): after an update or a new build, `hidecore
  start` unregisters and registers the agent again when the running daemon
  is not its own version, or none runs. The record outlives `hidecore stop`:
  a build changed while stopped is refused at first, launchd corrects the
  record when it tries again ten seconds later, and registering once more
  then works. `hidecore start` does that by itself, in about 20 s. An update
  signed with the same Developer ID is not refused: the update unregisters the
  old agent and the new version registers its own, which starts at the first try.
- That correction can fail for good. When launchd is refused, macOS deletes
  its record of the agent and makes a new one, and once, on 21 December 2026,
  the new one had no app (`fullPath is nil, container=(null)` from
  `backgroundtaskmanagementd`). No start works under that identifier again:
  not after unregistering, nor from another folder. Local builds went through
  that correction every time, so they no longer have an agent. *The signed app
  registers under that same identifier, on that same Mac, at the first try: what
  was lost was the ad hoc builds' record.*
- Opening the app runs the bundle's `hidecore start` when no daemon of its
  version answers, so there is one way to start. A daemon that stops while
  the window is open stays stopped until the user asks for it.
- A development bundle has identifiers of its own
  (`io.github.youhide.hidecore.dev`). macOS keeps one record for each
  identifier, and a development build next to an installed hideCore would
  overwrite the installed one's.
- A clean stop has one deadline (20 s), shorter than launchd's 30 s, so a
  guest stuck on a share is powered off rather than killed with the daemon.
