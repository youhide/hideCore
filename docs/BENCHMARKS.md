# Benchmark method

Performance is a requirement, not a claim. This document says what is measured,
how, and how the results are published. A number goes on the website only if
it came out of this method and its raw results are in the repository.

## Rules

1. **Same machine, same day, same build of everything.** Each run records the
   machine, the macOS version, power source and the version of every engine.
2. **One engine at a time.** The others are quit, their VMs stopped and their
   helpers idle. Measurements start after the machine has been idle for five
   minutes.
3. **Equal resources where they can be set.** The same CPU count and memory
   ceiling for every engine that lets you choose (Docker Desktop, Colima,
   Podman, hideCore). Engines that manage memory dynamically (OrbStack) run
   with their defaults, and the report says so.
4. **Repeat and report the spread.** Every scenario runs at least ten times;
   the report gives the median and the 95th percentile, never only the best.
5. **Plugged in**, except the battery scenario. Low Power Mode off.
6. **Publish everything,** including the scenarios hideCore loses.
7. **Real images.** Images are pulled before timing starts, except where the
   scenario is the pull itself.

## Machines

| Machine | Role |
|---|---|
| Apple silicon (M5) | The reference: the numbers that decide releases. |
| Intel MacBook Pro 2018, i7-8750H, 16 GB, macOS 15 | Intel compatibility and regressions. |
| A Linux and a Windows machine | From M7 and M8 on. |

## Engines compared

OrbStack, Docker Desktop, Colima (with its Virtualization.framework backend)
and Podman (`podman machine`), each at its latest release on the day of the run.

## Scenarios

### Start-up

| Scenario | Measured |
|---|---|
| Cold start | From the start command (or opening the app) to the first successful `docker info`, after a reboot of the engine. |
| Warm start | The same, with the engine stopped but its files in the page cache. |
| Wake from idle | From a `docker info` sent to an idle (frozen) engine to its answer. |
| Container start | `docker run --rm alpine true`, timed with `hyperfine`. |
| App start | From launch to the first window drawn. |

### Idle cost

| Scenario | Measured |
|---|---|
| Idle memory | Memory footprint of every process of the engine, VM included (`footprint` on macOS), after ten minutes with no containers. |
| Idle memory, busy before | The same, after a build that filled the guest's page cache: does the memory come back? |
| Idle CPU | Average CPU over ten minutes with no containers, and with one idle `postgres` container. |
| Energy | `powermetrics` energy impact over an idle hour, on battery. |

### Files

| Scenario | Measured |
|---|---|
| Small files | `npm ci` of a mid-size project in a bind mount. |
| Hybrid storage | The same with hideCore's hybrid mode on, against a named volume. |
| Large sequential | `fio` sequential read and write on a bind mount. |
| Random I/O | `fio` 4 KiB random read and write on a bind mount and on a volume. |
| Metadata | `git status` and `find` in a large repository (the Linux kernel) in a bind mount. |
| File events | Time from a file saved on the Mac to an `inotifywait` in a container seeing it. |

### Network

| Scenario | Measured |
|---|---|
| Throughput | `iperf3` between the Mac and a container, both directions. |
| Published port latency | Request latency to an HTTP server on a published port (`wrk` or `oha`). |
| Outbound | Download of a large file from a container. |

### Builds

| Scenario | Measured |
|---|---|
| Cold build | `docker buildx build` of reference Dockerfiles (Node, Go, Rust, Python) with an empty cache. |
| Cached build | The same after changing one source file. |
| Cross-architecture | Building and running an amd64 image on Apple silicon (Rosetta against QEMU). |

### Real workflows

- `docker compose up` to healthy for a reference project (web app, database,
  cache), and the time to the first page served.
- The owner's own projects, from the [acceptance list](ROADMAP.md#acceptance):
  time to up, and time from saving a file to the hot reload.

## Tooling

`hidecore-bench` runs the scenarios: it sets each engine up, runs the commands
(through `hyperfine`, `fio`, `iperf3` and friends), samples memory and CPU, and
writes one JSON file per run to `bench/results/<date>-<machine>-<engine>.json`. The
reference projects and Dockerfiles live in `bench/fixtures/`. Today it covers
M0's baseline (cold start, container start, idle CPU and memory); the other
scenarios join as hideCore can run them. How to run it:
[bench/README.md](../bench/README.md).

Benchmarks run by hand, on the Macs: hosted runners cannot run the engines and
would measure noise.

## Reports

Each release gets a report in `bench/reports/`: the table of medians and 95th
percentiles per engine, the machine and versions, and notes on anything
unusual. The website links to it.
