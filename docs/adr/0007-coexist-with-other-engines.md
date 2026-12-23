# 0007. Coexist with other Docker engines

- **Status:** Accepted, but for the current context: see [ADR 0030](0030-docker-commands-go-to-hidecore.md).
  `/var/run/docker.sock` cannot be taken yet: [ADR 0034](0034-docker-s-usual-socket-leads-to-hidecore-when-asked.md)
- **Date:** 2026-12-21

## Context

People try hideCore on a machine where OrbStack, Docker Desktop or Colima
already runs, and the benchmarks need all of them installed side by side.
Engines that grab `/var/run/docker.sock` and rewrite the Docker configuration
make switching painful.

## Decision

hideCore exposes its engine on its own socket (`~/.hidecore/run/docker.sock`)
and a `hidecore` Docker context. It takes over `/var/run/docker.sock` or the
default context only when the user asks (`hidecore docker default on|off`), and
gives them back exactly as it found them.

## Alternatives considered

- **Take over the default socket on install:** fewer steps for new users, and a
  broken setup for everyone else.

## Consequences

- Switching engines is one command, so is comparing them.
- The app's welcome offers to make `hidecore` the current context, and to undo
  it. It changes that one entry of Docker's `config.json`. `hidecore delete`
  goes back to the default context if `hidecore` was the current one, since
  Docker fails on a context that is gone.
- `hidecore migrate --from orbstack | docker-desktop` copies images and volumes
  without removing the source.
- Tools that ignore Docker contexts and hard-code `/var/run/docker.sock` need the
  takeover; the docs say so.
