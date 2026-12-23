# 0006. A per-user daemon, and a small privileged helper

- **Status:** Accepted. There is no helper yet: the first one was withdrawn, see [ADR 0034](0034-docker-s-usual-socket-leads-to-hidecore-when-asked.md).
- **Date:** 2026-12-21

## Context

Virtualization.framework, vsock, VirtioFS and user sockets need no privileges.
A few features do: the `/var/run/docker.sock` link, a resolver for the
`hide.local` domains, routes to container IPs. A daemon running as root would
make every bug a privilege bug.

## Decision

`hidecored` runs as the logged-in user (a launch agent on macOS). Privileged
work goes through a separate helper (installed with `SMAppService` on macOS)
that performs a fixed list of operations, each with validated arguments, and
takes no free-form commands.

## Alternatives considered

- **A root daemon:** simpler plumbing, a much larger attack surface.
- **No privileged features:** no domains, no container IPs, no default Docker
  socket; too much of the product lost.

## Consequences

- Everything works without the helper; installing it is optional and asked for
  only when a feature needs it.
- The helper is small enough to review in full.
- The control and Docker sockets are reachable by the user only (`0600`, or a
  pipe restricted to the user's SID on Windows).
