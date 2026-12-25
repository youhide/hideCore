# 0026. Memory is shown by who holds it, and what nobody holds is shown too

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

People want to know what a container or a machine costs their computer. There are
two answers, and they are about different things:

- **Inside,** Linux counts for each cgroup what is charged to it.
- **Outside,** the VM is one process. macOS counts its footprint, what it would get
  back if the process ended.

They do not add up by themselves. Tried in QEMU, where the outside is the VM's memory
that the process has touched, with containers that hold random bytes:

| Step | Outside | Used inside | Held by containers | Outside, not used inside |
| --- | ---: | ---: | ---: | ---: |
| The engine, idle | 390 MiB | 230 MiB | 0 | 159 MiB |
| Five containers: two fill memory, one writes a 500 MB file | 1096 MiB | 942 MiB | 496 MiB | 154 MiB |
| One of them stopped | 1286 MiB | 730 MiB | 192 MiB | 556 MiB |
| All stopped | 1287 MiB | 263 MiB | 0 | 1024 MiB |

What Linux frees stays with the VM's process ([ADR 0010](0010-memory-comes-back-by-stopping.md)).
So the sum of the containers says little of what the computer misses, and the
footprint alone looks like a leak.

The numbers of a cgroup need care too. `docker stats` leaves out only the page cache
that was not used lately. A container that reads a large file twice "uses" it, although the
kernel would drop it at once; and the cache of a file that several share is charged to
whoever read it first.

## Decision

**What something holds** is what is charged to its cgroup, without the copies of files
on a disk and the kernel's caches that it can take back:
`memory.current − (file − shmem) − slab_reclaimable`. That is what becomes free when
it ends. Files in `/dev/shm` and in a `tmpfs` count: they exist nowhere else. The
same formula is used for a container's page, the list in Activity, the machines and
the engine (`hidecore_core::costs::held`), on Docker's numbers and on the kernel's.

**The VM's memory is split in parts that add up to its footprint:** the containers,
the machines, Docker (the engine and what builds), Kubernetes while it is on (what runs the
cluster, its pods being containers), Linux itself (what is left of the
used memory), the copies of files, all of them together and charged to nobody, and
what is **not in use**: the footprint without all that Linux has in use now. The last
one is what was freed and did not go back, and what the VM's process needs for
itself, which cannot be told apart from outside.

**Processor time** is shown for each container and machine, from its cgroup, and for
the VM's process, from the host. The difference is not shown. With short bursts of
work the cgroups counted 2.59 processors where the process had used 2.38: time that
the host gave to somebody else is counted inside too. What is left after a subtraction
of the two is noise as often as it is a cost.

The agent reads the numbers when somebody looks, in milliseconds. The daemon asks it only
while the VM runs, and that is not a use of it: a window left open neither wakes the VM nor
keeps it from sleeping.

## Consequences

- hideCore's numbers for containers are lower than those of `docker stats`, by the
  copies of files in use.
- No container is said to cost a share of the footprint. That would need a rule for
  who pays for what nobody uses, and any rule would be made up.
- Pages that containers share (the same library from the same image layer) are among
  the copies of files, once. Nothing merges the memory of programs.
- What is held is not what the computer gets back. Stopping a container moves its part to
  "Not in use"; stopping the VM returns it.
- The parts are read one after the other, so they can be off by what changed in
  between; a part below nothing is shown as nothing.
- Network and disk are counted for containers only.

## On a Mac

Tried on the Intel Mac, ten seconds after each step. The total is the footprint that
macOS shows for the VM's process.

| Step | Total | Containers | Copies of files | Not in use |
| --- | ---: | ---: | ---: | ---: |
| The VM just started | 536 MB | 0 | 197 MB | 192 MB |
| A container with 700 MB in `/dev/shm` | 1.3 GB | 702 MB | 208 MB | 236 MB |
| It stopped | 1.3 GB | 0 | 208 MB | 951 MB |
| Another wrote and read a 1 GB file, and ended | 1.6 GB | 0 | 209 MB | 1.3 GB |
| One that runs has read a 500 MB file twice | 1.6 GB | 3 MB | 722 MB | 709 MB |

`docker stats` says 493 MiB of that last container. An Ubuntu machine that does nothing
holds 9 MB. The total was never below what Linux uses, and about 190 MB of "Not in
use" are there from the start.

Still to do on Apple silicon: the same, and after the balloon was asked for memory.
