# 0010. Memory comes back by stopping the VM, not by ballooning

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

Giving unused memory back to the Mac is one of hideCore's promises. The
architecture planned to do it with Virtualization.framework's memory balloon.
The M1 spike ([results](../spikes/m1-hello-vm.md)) measured it on the Intel
Mac, macOS 15:

- The balloon inflates inside the guest (its available memory drops from
  1.9 GiB to 0.4 GiB), but the VM process's footprint does not move. The pages
  stay *dirty* with nothing *reclaimable*: to macOS they are memory in use,
  which it may compress or swap but never discards. Host memory pressure
  changes nothing.
- Saving a VM's state to disk (`saveMachineStateTo`, which would let a frozen
  VM give all its memory back) does not exist on Intel Macs: the framework
  lacks the method.
- Pausing and resuming takes milliseconds on both, and the guest boots in
  2.4 s with a generic kernel.

The Apple silicon behavior cannot be measured until hideCore is usable there:
the M5 only runs finished builds. Linux needs no VM, and on Windows WSL2
returns memory itself (`autoMemoryReclaim`), so this is a macOS matter.

## Decision

The VM's memory is returned by **stopping the VM**, in this order:

1. **Nothing running:** when no container or machine runs and nothing has used
   hideCore for the idle period, the daemon powers the guest off cleanly. All
   of its memory goes back to macOS. The next connection to the Docker socket,
   a forwarded port or any `hidecore` command boots it again before the
   connection goes through. Docker's state lives on the data disk, so nothing
   is lost. This is the default on every Mac.
2. **Containers running but idle:** where the host can save a VM's state, the
   daemon saves it and stops the VM, and restores it on the next connection.
   Where it cannot (Intel), the VM is only paused: no CPU, its memory kept.
3. **Containers running and busy:** the balloon still runs where it gives
   memory back, which is measured on Apple silicon before it is relied on.

Each step is a capability the macOS backend reports at runtime
(`Vm::savable`, and the balloon's measured effect), never an assumption about
the Mac's architecture. Every Virtualization.framework call goes through one
guard that turns Objective-C exceptions into errors.

Making a cold boot fast becomes a requirement: under a second from the
connection to a Docker reply is the goal, through a trimmed kernel and a quick
start of the engine.

## Consequences

- The guest must tolerate being powered off at any idle moment: the agent
  syncs and unmounts, and `dockerd` shuts down cleanly. Containers set to
  restart come back on boot, as after a reboot.
- After a login or a restart of the daemon nobody may use hideCore for a while, and
  what ran would stay away until then. So the daemon keeps a note,
  `~/.hidecore/returns`, while something runs, and boots the VM by itself if it finds
  one. Without a note nothing boots before it is used. The note goes only once Docker
  answers and nothing runs: before that, what is to return has not started yet.
  It also goes when the user puts hideCore to sleep.
- On Intel Macs, a VM with containers running holds the most memory its guest
  has ever used, until it stops. The app says so, and offers a restart that
  keeps the containers. This is documented, not hidden.
- Boot time joins the benchmarks, and the kernel configuration is trimmed to
  the devices Virtualization.framework exposes.
- [ADR 0009](0009-apple-silicon-first.md) stands, except that Apple silicon
  is tested through the finished product the owner uses on the M5, not
  through spikes.
