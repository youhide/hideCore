# 0034. Docker's usual socket leads to hideCore when the user asks

- **Status:** Withdrawn. The helper brought the whole Mac down the first time it ran, and is
  not in the app: see [What happened](#what-happened). No release ever had it.
- **Date:** 2026-12-23

## Context

Docker's own commands reach hideCore through its context
([ADR 0030](0030-docker-commands-go-to-hidecore.md)). Some tools know no contexts and open
`/var/run/docker.sock`: Docker's SDK for Python among them. On a Mac with no other engine
there is nothing at that path, and they fail.

Only root writes in `/var/run`, and macOS empties it each time it starts. So the link has to
be made at every start of the Mac, by a program that runs as root.
[ADR 0006](0006-per-user-daemon-and-helper.md) foresaw one, and
[ADR 0007](0007-coexist-with-other-engines.md) says when: if the user asks, and what was
there comes back exactly.

## Decision

`hidecore-helper` is a program of its own in the app, which macOS runs as root once the user
turned the setting on, and allowed it in System Settings. It makes the link, and puts back
what was there.

1. **On demand.** It is a launch daemon of the app's, registered through `SMAppService`
   ([ADR 0013](0013-the-daemon-is-the-app-s-launch-agent.md)). `launchd` listens at its socket
   and starts it for each connection. It answers one and ends: nothing of ours stays running
   as root.
2. **Two orders, no arguments:** `take` and `give-back`. Whom it serves comes from the kernel,
   which knows who connected. The user's home comes from the system's own list of users, and
   the link always leads to `.hidecore/run/docker.sock` in it. No caller can name a path.
3. **Only the user at the screen is served.** The link is one for the whole Mac.
4. **What was there waits beside it,** as `docker.sock.before-hidecore`, and comes back with a
   rename. If somebody else took the link since, `give-back` leaves theirs. What is no link,
   but another engine's own socket, is never touched.
5. **The wish is a note in `~/.hidecore`, not a setting in the file.** A line in `config.toml`
   cannot make macOS allow anything. The daemon asks for the link when it starts, so it is
   there after each login.
6. **It goes with hideCore.** Turned off, by `hidecore leave` and by `hidecore delete`, the
   link is given back and the helper is taken out of the system. After an upgrade through
   Homebrew, which runs `leave`, the next start has both again.

## What happened

On 2026-12-23 the signed 0.3.0, not published, was tried on the Intel Mac with macOS 15.8.3
(24H241). The moment the user allowed hideCore in System Settings, the Mac went down and
started again: the kernel panics when `launchd`, process 1, ends, and `launchd` had ended
itself.

```text
initproc exited -- exit reason namespace 7 subcode 0x1 description:
failed to marshall spawnattrs: offset = 327, left = 33, expected = 609
```

`launchd`'s own log ends there too. It took the helper in, listened at its socket, had the
first connection half a second later, made a copy of the job for that connection, as
`inetdCompatibility` asks, and started `xpcproxy` for it. Its next line would have been about
that program's start.

So a program that did nothing wrong, and never ran, was enough. The text is `launchd`'s own:
what it packs for the new process was larger than the room it had made. The app's agent is
registered in the same way and has started hundreds of times. What only the helper has is
`Sockets` with `inetdCompatibility`: a copy of the job for each connection. That this is the
cause is likely and not proven, since a proof takes a Mac down once more. No public report of
it was found. But `launchd.plist(5)` says of the key: "For new projects, this key should be
avoided." This record had missed that.

What follows from it:

- `inetdCompatibility` is not used again in anything registered through `SMAppService`.
- A new kind of job for `launchd` is tried first on a Mac that nobody works on, or in a macOS
  virtual machine, which needs Apple silicon. Never on the owner's Mac while they use it.
- Another try would ask `launchd` for as little as possible: first of all a plain job in
  `/Library/LaunchDaemons` that makes the link when the Mac starts, and ends. Nothing listens,
  and no program of ours runs as root. It stays behind when the app is only thrown away, and
  then the link leads nowhere. If something has to listen, it is one ordinary daemon that takes
  its socket through `launch_activate_socket`.
- Until then tools that know no contexts need `DOCKER_HOST`, or `docker context use` in what
  starts them.

The rest of this record is as it was built. The code is in the history: ddc4fd6, and the
commit that took it out.

## Alternatives considered

- **A script in `/Library/LaunchDaemons`, put there with the user's password:** works for a
  local build too, but nothing takes it away when the app goes to the Trash.
- **A password at each start of the Mac:** nobody would keep it on.
- **`DOCKER_HOST` in the shell:** needs no root, but it overrides every context, and programs
  that are not started from a shell do not see it.
- **XPC between the two:** what Apple's own examples use. It needs Objective-C on both sides,
  for one word. A socket that `launchd` hands over is standard input to the helper, and all of
  it is safe Rust.
- **Checking the caller's signature:** every program of the user's can already ask for the same
  through `hidecore`. All that it gets is that the user's own engine is found.
- **Taking the link at the first start:** ADR 0007 stands. Another engine may live there.

## Consequences

- Tools that know no contexts work, with no variable to set.
- Two engines that both want the link take turns: the one that started last has it. hideCore
  asks once at its start, and does not fight over it.
- Only a release has the helper. A local build says so.
- On Linux the same needs another way: `/run` is root's there too, and there is no
  `SMAppService`. `DOCKER_HOST` stays the answer for now.
- To be checked with a signed app: that macOS asks once, that the helper stays allowed after
  an update of the app, and that it is taken out without a password.
