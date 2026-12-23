# Benchmarks

The method is in [docs/BENCHMARKS.md](../docs/BENCHMARKS.md). Results live in
`results/`, one JSON file per engine and run; reports per release in
`reports/`.

## M0 baseline

Measures the other engines before hideCore exists: cold start, container
start, and idle CPU and memory. It stops and starts the engine, so its
containers stop.

1. Quit every engine but the one to measure, and leave the Mac idle for five
   minutes, plugged in.
2. Run, from the repository's root:

   ```bash
   cargo run --release -p hidecore-bench -- baseline --engine orbstack --note "default settings" --yes
   ```

   Engines: `orbstack`, `docker-desktop`, `colima`, `podman`. Give Docker
   Desktop, Colima and Podman the same CPUs and memory beforehand, and say so
   in `--note`. A full run takes about 15 minutes (ten cold starts, twenty
   container starts, ten idle minutes); `--only`, `--cold-runs`, `--runs` and
   `--idle` shorten it for a try.
3. Commit the file it writes to `bench/results/`.

`hidecore-bench host` prints what a result records about the machine.

## OCI runtimes

`runc`, `crun` and `youki` against each other, on Linux: [oci-runtime/](oci-runtime/README.md).
