# M1 spike: hello VM

- **Date:** 2026-12-21
- **Machine:** MacBook Pro 2018 (MacBookPro15,1), Intel i7-8750H, 16 GB,
  macOS 15.8.3. OrbStack's VM was running in the background, so timings are
  noisier than a benchmark run allows (see the ranges).
- **Guest:** Linux 6.18.70, x86_64 `defconfig` plus
  [`guest/kernel/hidecore.config`](../../guest/kernel/hidecore.config),
  `hidecore-guest` as PID 1 in a 412 KiB initramfs, 2 vCPUs, 2 GiB.
- **How:** `cargo run --release -p hidecore-platform --example spike --
  guest/out/x86_64`, three runs.

Apple silicon (the M5) has not been tried yet.

## Results

| What | Result |
|---|---|
| Boot, `start()` to the agent's hello over vsock | 2.43 s. `start()` returns after 0.51 s; the guest's clock reads 0.85 s at the hello; about 1 s goes before the kernel's clock starts. |
| vsock round trip (500 pings) | median 128–272 µs, p95 ~200 µs |
| virtio-fs, guest writes 256 MiB to the share, synced | 105–221 MiB/s; the Mac sees the file at the same path |
| Pause | 8–20 ms |
| Resume | 0.7–1.7 ms; the agent answers 1–2 ms after |
| Disk discard (ext4 `-o discard` on a sparse raw image) | 6 MiB → 1030 MiB after writing 1 GiB → 6 MiB after deleting it |
| Memory balloon | the guest gives memory up (available 1919 → 387 MiB), **but macOS gets none back** (below) |
| Power off, from the request to `Stopped` | ~0.5 s |

### Memory

| Step | Host footprint | Host resident | Guest available |
|---|---|---|---|
| Booted | 358 MiB | 634 MiB | 1919 MiB |
| Guest holds 1200 MiB | 1559 MiB | 1835 MiB | 707 MiB |
| Guest frees it, drops caches | 1559 MiB | 1836 MiB | 1939 MiB |
| Balloon target 1024 MiB | 1559 MiB | 1836 MiB | 907 MiB |
| Balloon target 512 MiB | 1559 MiB | 1836 MiB | 387 MiB |
| …20 s later | 1559 MiB | 1836 MiB | 387 MiB |
| Balloon released | 1559 MiB | 1836 MiB | 1904 MiB |

Memory the guest has touched once stays with the VM process until the VM
stops. The traditional balloon inflates in the guest, but on this Mac
Virtualization.framework does not return the pages to macOS.

## What it means

- **Idle freeze by pausing works:** pausing and resuming take milliseconds,
  and the agent answers right away. Waking on the next connection costs
  nothing a user can notice. After a resume the host sets the guest's clock.
- **Discard works:** deleting in the guest shrinks the data disk on the Mac.
  The architecture's open question is closed.
- **virtio-fs at the same path works** as the architecture assumes.
  Throughput is to be measured properly in the benchmarks, against the others.
- **Memory is the real problem.** Returning memory to macOS is a promise of
  the product, and the balloon alone does not keep it here. Next, in order:
  1. Run the same test on the M5 with the newest macOS: Apple silicon may
     behave differently.
  2. Deep freeze: save the VM's state, stop it (freeing all its memory), and
     restore it on the next connection (`saveMachineStateTo`, macOS 14+).
     Measure the restore time and the memory after it.
  3. Look at what OrbStack's VM process does under the same load, to know
     what is possible.
- **Boot has room:** 2.4 s with a generic `defconfig`. A trimmed kernel (only
  the drivers Virtualization.framework exposes) and a look at the second
  before the kernel's clock starts should bring it well under a second.
