# 0043. Who starts hidecored on Linux

- **Status:** Accepted
- **Date:** 2026-12-23
- **Amends:** [ADR 0028](0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md), section 4, and
  [ADR 0035](0035-hidecore-starts-at-login-unless-told-not-to.md)

## Context

ADR 0028 says that without systemd nobody gives the box its cgroups, so hideCore does not start.
That is no longer so. hideOS has [oxinit](https://github.com/youhide/oxinit) as its PID 1, and
`oxinit --user` runs a person's services, each in a cgroup of its own, where what starts the
session hands that person the cgroup of the session. Other systems have other managers, and on
those the user can still start a daemon themselves.

Three programs called `systemctl` each in their own way: the command line to start and stop, the
daemon to keep to **Start at login**, and both to tell whether hideCore is meant to run.

## Decision

### 1. One type says who it is

`hidecore_core::service::Manager`, for the command line, the daemon and the app alike:

| | It is there if | Start and stop | Start at login |
|---|---|---|---|
| **systemd** | `/run/systemd/system` is, as `sd_booted` tells it | `systemctl --user`, unit `hidecore.service`, as before | The user's choice (ADR 0035) |
| **oxinit** | `$XDG_RUNTIME_DIR/oxinit/control.sock` is | `oxctl --user`, unit `hidecore` | The system's: oxinit has nothing to enable. What its units ask for starts |
| **an older oxinit** | the same, and it is older than 0.2.3 | `hidecore start` runs the daemon by itself. `hidecore stop` ends it | Not at login |
| **another** | None of these is | A daemon that runs is used as it is. `hidecore stop` ends it. `hidecore start` says which program has to be started, and that it needs a cgroup of its own | Whoever starts it decides |

Where the system decides about the login, Settings says so and has no switch.

With oxinit, a package has the unit in `/usr/lib/oxinit/user-units`. An AppImage writes it to
`~/.config/oxinit/user-units`, and `hidecore stop` takes it away, as with systemd.

**The unit needs oxinit 0.2.3**, for `subgroup = "daemon"`: the daemon starts below the service's cgroup,
whose controllers it hands on to the box. An older oxinit refuses the unit for that word, and goes on with
the others. Then hideCore runs without it: `hidecore start` starts the daemon by itself, in a cgroup that
it makes beside oxinit's own, and says which version would keep it running. Nobody starts it again if it
breaks, and it does not start with the session. There is no second unit for those, since no hideCore with
this one was released before oxinit 0.2.3 was. Which one it is, the oxinit that runs says
(`oxctl --user version`), and one that does not know the question is an older one.

When it ends, the daemon takes back what the service's cgroup handed on, and `hidecore stop` asks it to
quit before it asks oxinit.

#### After a daemon that was killed

Then nobody takes it back, and the box's cgroups are still there. Whoever starts the next daemon has to
remove them first, and a machine's own system has made some that belong to its users, whose IDs are not
the user's ([ADR 0031](0031-on-linux-a-machine-has-ids-of-its-own.md)). Three ways out:

1. **The manager removes them.** It handed the cgroup out, so it is the one to take it back, whoever
   owns what is below. systemd does so since 258: the user's asks the system's (`RemoveSubgroupFromUnit`),
   which takes only what is below that user's own cgroup. oxinit has the same two instances. It would
   need a request for its system instance to remove a cgroup below a service's of `oxinit --user`, by
   who asks: only the user whose session it is, and only below that session's cgroup.
2. **hideCore removes them**, in a user namespace with the user's own IDs, which needs no root.
   `hidecore start` and the app can, since they are not in the service's cgroup, and take only the box's
   own, by the service's name, with no process in it. The manager's own restart cannot use it, unless it
   starts the daemon below the service's cgroup, as systemd does since 254 if told so
   (`DelegateSubgroup`), and oxinit since 0.2.3 (`subgroup`).
3. **They do not come to be.** A machine's system needs cgroups that it may divide, or it is no whole
   system. Elsewhere, outside the service's, they would escape its limits, and `hidecore stop` or a
   logout could leave them behind. A new cgroup for each start does not help either: what stops the next
   one is that the service's is divided, not the name of the box's.

We do 2 everywhere, and 1 is what would make it unnecessary. So a killed daemon comes back by itself, also
with a machine running, and the machine with it. Only with a systemd before 254 it takes `hidecore start`,
or opening the app.

### 2. Without some controllers it runs, and says what is missing

A cgroup that belongs to the user is needed, since the box is frozen and ended by it. The
controllers are not. A session may have none of them, or only `memory` and `pids`, as in the
first of hideOS.

- hidecored starts with whatever there is, by what `cgroup.controllers` says and never by a version.
  Limits in Settings that need a missing one are left out: the engine would not start with them.
- It says so once: in its log all of them, with what does not work then. In `hidecore status`, and in
  Settings in the place of the limit, only `memory`, `cpu` and `pids`. Most systems give a user neither
  `cpuset` nor `io`, few containers ask for them, and Docker itself warns when one does.
- How much memory the engine takes cannot be told without `memory`. Then there is no figure, and
  not a zero.

### 3. The app closes the app

Before a package goes, `hidecore leave` closes the app over D-Bus. It used systemd's `busctl` for
that, and now the app's own program, `hidecore-ui --leave`, which speaks D-Bus already.

### 4. A window for one of the two display systems

`hidecore-ui` has the Cargo features `wayland` and `x11`, both on, as in our packages. Built with
`wayland` alone it needs neither `libxcb` nor `libxkbcommon-x11`, for a system that has no X11.

## Alternatives considered

- **A setting that names the manager.** It can be seen, and a wrong one would be one more thing to
  explain.
- **OpenRC, runit, s6 and dinit too.** Each has another idea of a user's services, or none, and
  nobody has asked for them. The third row holds for all of them.
- **Starting the daemon from the app where nobody is known.** The containers would end with the
  desktop's session at best and with the window at worst, and the box would be in the app's cgroup.
- **Not starting without `memory`.** Docker runs containers without it, and most set no limit.

## Consequences

- With systemd nothing changes for the user.
- On oxinit, `hidecore stop` counts for this session: at the next login the system's units decide.
- Whoever runs hideCore in another way has to give it a cgroup that is the user's, and hears so from
  the daemon's log if they did not.
