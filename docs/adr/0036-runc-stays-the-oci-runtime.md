# 0036. runc stays the OCI runtime

- **Status:** Accepted
- **Date:** 2026-12-23

## Context

An OCI runtime makes each container: `containerd` calls it to create, start, enter and
delete one, and BuildKit for every `RUN`. The guest carries `runc`, from Docker's static
release ([ADR 0011](0011-the-guest-system-image.md)), and
[ADR 0003](0003-moby-in-the-guest.md) left open whether another should take its place. Two
others are kept up and say that they can: `crun`, in C, and `youki`, in Rust. The runtime is
to be chosen once, for the VM and for the box on Linux
([ADR 0028](0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md)).

Measured and tried were the latest releases, as their projects build them: `runc` 1.6.1,
`crun` 1.32 and `youki` 0.9.0, beside the `runc` 1.5.3 of Docker 29.10.2, which is what the
guest has today.

### Times and memory

On a cloud VM with 4 processors (Xeon, 2.1 GHz, Linux 6.18.44), with nothing else running,
under Docker 29.10.2 with `overlayfs`. The runtimes took turns, and the first five rounds
were dropped. Medians, with the 5th and 95th percentile:

| | `runc` 1.5.3 (today) | `runc` 1.6.1 | `crun` 1.32 | `youki` 0.9.0 |
|---|---|---|---|---|
| Create, start to exit, and delete, runtime alone (200) | 74 ms (64–86) | 74 ms (65–88) | 35 ms (22–51) | 48 ms (39–59) |
| `docker run --rm busybox true` (100) | 249 ms (224–288) | 254 ms (229–280) | 204 ms (174–231) | 221 ms (199–254) |
| The same again, later (100) | 267 ms (238–302) | 271 ms (244–306) | 214 ms (186–254) | 239 ms (209–262) |
| `docker exec` of `true` (200) | 75 ms (69–87) | 78 ms (71–88) | 32 ms (28–37) | 48 ms (40–60) |
| Peak memory of `create` (100) | 9.2 MiB | 8.9 MiB | 2.2 MiB | 3.0 MiB |
| Each idle container, all included (5 times 30) | 5.1 MiB | 5.2 MiB | 5.0 MiB | 5.0 MiB |

The times have three limits. The computer's cgroup tree gave Docker no memory, processor or
`io` controller, so no limit was being set. A small program stood in front of every runtime
under Docker, to take out what `crun` refuses there (below). And they are not a Mac's: only
the differences between the columns count.

What stays of a container is `containerd`'s shim, 4.2 MiB of it, and that is the same with
each. The runtime is gone once the container runs.

### What breaks

The guest's own kernel and base image were booted in QEMU, with each runtime in `runc`'s
place behind our wrapper ([ADR 0017](0017-hybrid-folders-through-an-oci-runtime.md)), and 68
checks run on it: limits, `docker update`, `--init`, `--privileged`, devices, health checks,
restart policies, pause, tmpfs, read-only, mounts, `exec`, terminals, shared namespaces,
Docker's seccomp profile and one of our own, builds, Compose, systemd in a container, hybrid
folders, and checkpoint and restore with CRIU added, which the guest does not carry. Then a
part of them with `--userns-remap`, and in a box: a user namespace with the controllers that
a user's systemd hands on, which are cpu, memory and pids.

| | `runc` 1.6.1 | `crun` 1.32 | `youki` 0.9.0 |
|---|---|---|---|
| **In the box: `docker run`** | works | **no container starts** | **no container starts** |
| A program that is not there, or may not run | 127, 126 | `run` ends with 125, `exec` with 128 | the same as `crun` |
| `docker update` | works | fails in the VM | works |
| systemd, BuildKit, Compose, hybrid folders, checkpoint | work | work | work |

- **The box.** Docker writes an empty `blockIO` into every container's configuration. `crun`
  takes it for a request of the `io` controller, which a user's services do not get, and
  gives up. `youki` stops at the devices' BPF program, which the kernel does not let a user
  namespace load; `runc` goes on without it.
- **Exit codes.** Docker finds out from the text of the runtime's error whether a program
  was missing (127) or not executable (126), and knows `runc`'s words. Scripts and CI go by
  these numbers.
- **`docker update`** has `crun` open `/dev/stdin`, a link that the VM's `/dev` lacks.
- One more failure, of `youki`'s, is not described here: its maintainers hear of it first.
  The decision does not rest on it.

Our wrapper takes little for granted: that `create` or `run` is among the arguments, with
`--bundle`, and that `runc` is at its path. All three fit. It reads no state and no errors.
BuildKit does not pass through it: it looks for a program named `runc`. Machines
([ADR 0023](0023-linux-machines.md)) use no OCI runtime: the agent makes them itself.

### What each costs to carry

| | `runc` | `crun` | `youki` |
|---|---|---|---|
| In the base image, compressed | 8.8 MiB (1.5.3), 4.4 MiB (1.6.1) | 2.3 MiB | 4.8 MiB |
| Where from, for both processors | Docker's release; its own; Alpine 3.25 (1.6.1) | Its own; Alpine 3.25 (1.31) | Its own; not in Alpine 3.25 |
| License | Apache-2.0, with libseccomp (LGPL) inside | GPL-2.0-or-later, its library LGPL-2.1-or-later | Apache-2.0 |
| Security fixes its change log names in 2026 | 4 CVEs | 8 CVEs | none named; [two in 2025](https://osv.dev/vulnerability/GHSA-4g74-7cff-xcv8) at least |
| Who | Open Container Initiative: seven maintainers, of several companies | The containers project; mostly two people | A CNCF project |
| Tested by Docker and containerd | Docker's releases carry it; all of containerd's integration tests | containerd: two jobs on Fedora, and left out of the main matrix. Docker's development image has it | By neither. `youki` runs containerd's tests itself, without three groups |

## Decision

**hideCore carries `runc`, the one in Docker's static release, in the VM and in the box.**

1. `crun` is faster: about 50 ms of 250 in `docker run`, and 43 of 75 in `docker exec`. That
   can be measured and is not what somebody at a keyboard notices. Against it stand a box in
   which nothing starts, exit codes that scripts read, and an `update` that fails.
2. Two of `crun`'s three failures could be worked around in our own code: the wrapper can take
   out the empty `blockIO`, and the agent can make the link. The exit codes need a change in
   `crun` or in Docker. After that we would still be the ones to test the pair, at every
   release of either.
3. `youki` is slower than `crun` and has the larger gaps.
4. **The version is Docker's too.** 1.6.1 is no faster. The fix that it has over 1.5.3
   for `tmpcopyup` ([CVE-2026-151720](https://github.com/opencontainers/runc/security/advisories/GHSA-xvf6-j2xc-68w3))
   concerns an option that neither Docker nor containerd uses. When a fix does concern us and Docker's
   release does not have it yet, `guest/build-base.sh` puts `runc`'s own static release over
   it, pinned in `guest/versions`. Until then the 4.4 MiB are not worth leaving the pair that
   Docker tests.

*Considered:*

- *`crun` in the VM and `runc` in the box.* The guest system is one image for both. Two
  runtimes would make a container behave differently on a Mac and on Linux.
- *Offering `crun` as a second runtime,* for `docker run --runtime`. Whoever chose it would
  meet the failures above, and hybrid folders would need a second wrapper.

## Consequences

- Nothing changes in the guest. `youki` as an alternative runtime leaves the list of what may
  come later.
- `docker exec` costs 75 ms here where 32 are possible. A health check pays it every time.
- What would open this again: `crun` starting containers without the `io` controller, and
  Docker giving 126 and 127 with it. `bench/oci-runtime/` shows both.
- **Not tried:** the 68 checks on `runc` 1.5.3, which the guest has had all along (its box is
  tried in ADR 0028), arm64, a Mac, limits while measuring, SELinux and AppArmor, GPUs,
  `docker checkpoint` in the box, the app's own box (its namespaces, IDs and controllers were
  made by a script), and Alpine's builds of the runtimes. None would change the decision:
  what rules the other two out is in their code, not in the processor or the build.

Raw results, scripts and how to repeat them: [`bench/oci-runtime/`](../../bench/oci-runtime/README.md).
