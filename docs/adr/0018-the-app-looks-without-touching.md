# 0018. The app reads Docker itself, on a socket that does not count as use

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

The app shows containers, images, volumes and networks, live. Docker's API
has all of it; the daemon's control API has the engine's state. The daemon
is a byte pipe to Docker and reads none of what passes
([ADR 0003](0003-moby-in-the-guest.md)).

The app's window stays open for hours, and mostly nobody looks at it. Every
connection to the Docker socket boots or resumes the VM and counts as use,
so a window that followed Docker there would keep the VM awake for as long as
it was open. An idle hideCore must cost nothing
([ADR 0010](0010-memory-comes-back-by-stopping.md)), with its window open too.

## Decision

1. **The app speaks the Docker API itself**, through `hidecore-client`, a
   crate it shares with the CLI. The daemon repeats none of it.
2. **Looking and doing use different sockets.** The daemon serves the same
   Docker API on `docker-watch.sock`, with other rules: a connection there
   never boots or resumes the VM and never counts as use. It is refused while
   the VM does not run, goes quiet while it is frozen, and closes when it
   stops. The app reads lists, events, details, logs and usage there. What
   the user asks for (start, stop, delete) goes through `docker.sock`, where
   waking the VM is right.
3. **The engine's state is pushed.** `watch` on the control socket turns the
   connection into a feed: the state now, and again at each change.
4. **Docker's events say when to read a list again.** Nothing is asked for on
   a timer. Events are gathered for a moment, and only the lists they touch
   are read. The stream opens before the first lists, so nothing falls in
   between. Only while no daemon answers does the app try again by itself,
   every three seconds at most.
   What the containers use has no events: the Activity section asks for it
   every two seconds, one container after the other on one thread, and only
   while the section shows, the window is visible and the VM runs. Docker's
   own stream would take a connection and a sample a second for each.
   Builds do have events, BuildKit's own: its history says when one starts and
   ends, and the steps of an open one come as they happen. BuildKit speaks
   gRPC, which Docker serves on the same socket (`/grpc`, then HTTP/2), so
   the rule holds for it too. Builds made by another builder than Docker's own,
   such as `docker buildx create` makes, are not in it.
5. **Blocking code on threads,** no asynchronous runtime: a thread for the
   daemon, three for Docker, one for each log or action. Only HTTP/2 needs a
   runtime, and has one inside the call, on the thread that waits for it. The app hears of news
   through one callback and takes a whole snapshot.

## Alternatives considered

- **The daemon follows Docker and serves its own model:** one more protocol
  for everything Docker already says, and every new field added twice.
- **Reading from `docker.sock` and closing at once:** each reading still
  counts as use, and boots a stopped VM.
- **A flag in the connection to `docker.sock`:** the daemon would have to
  read HTTP to find it.
- **Polling:** late when something happens, wasteful when nothing does.
- **`bollard`:** its types follow the newest API only, and it brings an
  asynchronous runtime ([ADR 0016](0016-migrating-between-docker-engines.md)).

## Consequences

- A window can stay open: the VM stops and freezes as if it were closed. While
  the VM is stopped the app shows what it last saw, and says that it is
  asleep. An app that has not seen the VM run yet has nothing to show: a stopped
  VM stays off, and a frozen one is resumed once, which takes milliseconds, to
  read what is in it. So it is for what the user opens then: a container's logs,
  its details, its files, or a build.
- With `idle.freeze = "no-traffic"`, the VM may freeze under live logs or
  usage, which then stand still until it is resumed.
- The daemon does not enforce that `docker-watch.sock` is only read: it would
  have to read HTTP. A change made there would work, without counting as use.
- What is only in Docker's answers (projects, health, ports) is worked out in
  `hidecore-client`, tested without a window, and ready for the CLI.
