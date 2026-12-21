# 0001. Record decisions in ADRs

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

A container platform involves many decisions that are hard to undo: the
hypervisor, the engine, the guest's design, the privilege model. Without a
record, the reasons behind them get lost and the same discussions come back.

## Decision

Record every significant decision as a short, numbered ADR in `docs/adr/`,
following the template in the [index](README.md), as hideTerm does.

## Consequences

- Writing an ADR takes a few minutes; reopening a discussion without context
  takes longer.
- `docs/ARCHITECTURE.md` describes how the system *is*; ADRs explain *why*.
