# 0008. MIT or Apache-2.0 license

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

hideCore is free and open source, as hideTerm is. Its dependencies and the
software it ships (Moby, containerd, the Docker CLI, GPUI) are under permissive
licenses.

## Decision

License hideCore under MIT **or** Apache-2.0, at the user's option: the
convention in the Rust ecosystem, and hideTerm's license.

## Consequences

- Compatible with the planned dependencies and with what the guest ships.
- GPL code cannot be copied in. The Linux kernel and the guest's GPL tools are
  shipped as separate programs with their sources available, which the guest
  image build documents.
- OrbStack is proprietary: its code, assets and interface are never copied.
- Check a dependency's license before adding it.
