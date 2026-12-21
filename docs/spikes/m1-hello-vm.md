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

Apple silicon is tried through the finished product, on the owner's M5.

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

A second round filled the guest's memory with incompressible data, as real
programs leave behind, and then looked closer:

- `footprint -p` shows the 1.3 GB as **dirty, 0 reclaimable**: macOS counts
  the ballooned pages as memory in use.
- Under host memory pressure (`memory_pressure -l warn`, 45 s) the VM's
  footprint did not move.
- Saving the VM's state (`saveMachineStateTo`) does not exist on Intel: the
  framework raises *unrecognized selector* for
  `validateSaveRestoreSupportWithError:`. The backend now checks for it and
  reports "this Mac cannot save a VM's state".

## What it means

- **Idle freeze by pausing works:** pausing and resuming take milliseconds,
  and the agent answers right away. After a resume the host sets the guest's
  clock.
- **Discard works:** deleting in the guest shrinks the data disk on the Mac.
- **virtio-fs at the same path works** as the architecture assumes.
  Throughput is to be measured properly in the benchmarks, against the others.
- **Memory comes back by stopping the VM**, not by the balloon:
  [ADR 0010](../adr/0010-memory-comes-back-by-stopping.md). That makes a fast
  cold boot a requirement.
- **Boot:** see below.

## Boot time

The first numbers (2.4 s) were taken while the kernel was building on the same
Mac. Booting with the Mac idle, and then old and new kernels in turns while
other builds ran (so both saw the same load), from `start()` to the agent's
hello:

| Kernel | Hello (6 runs) | Guest clock at hello |
|---|---|---|
| `defconfig` + fragment, gzip | 1073–1213 ms | 410–500 ms |
| …without `DEBUG_WX`, LZ4 | 803–930 ms | 270–360 ms |

`DEBUG_WX` checked the page tables twice at every boot (~107 ms); LZ4
decompresses faster than gzip, at the price of a 20 MB kernel instead of
15 MB. The agent's new `KernelLog` message reads the kernel's log over vsock,
which showed where the rest goes:

- ~150 ms before `start()` returns (Virtualization.framework's own setup);
- ~93 ms bringing up the CPUs, ~61 ms routing PCI interrupts through ACPI,
  ~12 ms in the jitter entropy self-test;
- the rest is the kernel's decompression and firmware, before its clock
  starts.

`tsc=reliable` and `no_timer_check` changed nothing; `pci=noacpi` does not
boot.

### A minimal kernel

The kernel is now built up from `allnoconfig` with only what the guest uses
([`guest/kernel/`](../../guest/kernel/)), and checked against Moby's own
`check-config.sh`. That check showed the `defconfig` kernel lacked 13 options
Docker requires (legacy iptables, NAT, bridge netfilter, `CGROUP_BPF`): it
would have failed in M2.

| | `defconfig`, gzip | minimal, LZ4 |
|---|---|---|
| Kernel size | 15 MB | 6.9 MB |
| Build from scratch | 21–26 min | 10 min |
| Hello, alternated runs, Mac busy (load ~15) | 1946–2915 ms | 1098–1445 ms |
| Guest clock at hello, same runs | 650–1030 ms | 390–480 ms |
| Hello, Mac less busy | — | 759–947 ms |
| Agent up in QEMU (emulated) | 12 s | 3 s |

Everything the spike measures still works on it: vsock, virtio-fs, pause and
resume, the balloon and discard. What remains in the kernel is about 80 ms
bringing up the second CPU, 90 ms evaluating ACPI's PCI interrupt routing
and about 10 ms per virtio device; telling the guest the TSC's frequency
(`tsc_early_khz`) did not help. The rest of the time is
Virtualization.framework's own, before and after the kernel runs.
