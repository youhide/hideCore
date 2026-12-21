# The guest

What runs inside hideCore's VM: a Linux kernel and an initramfs whose `/init`
is `hidecore-guest`, the agent that serves the host over vsock.

| File | What |
|---|---|
| `kernel/version` | The kernel release (an LTS) |
| `kernel/hidecore.config` | Every option the guest has, on any architecture, over `allnoconfig` |
| `kernel/hidecore-<arch>.config` | The options one architecture adds |
| `Dockerfile` | The build environment: compilers, cross toolchain, Rust with musl, QEMU |
| `build-kernel.sh` | Downloads and verifies the kernel, configures it, checks every option survived and Docker's needs, builds it |
| `check-docker.sh` | Checks a kernel configuration with Moby's own `check-config.sh`, pinned |
| `build-initramfs.sh` | Builds the agent statically and packs it as `/init`; makes an empty ext4 data disk |
| `boot-test.sh` | Boots kernel and initramfs in QEMU and waits for the agent |

## The kernel

It is built up from nothing (`allnoconfig`) rather than trimmed from
`defconfig`: only Virtualization.framework's devices (modern virtio over
PCI), what the agent and Docker use, and the platform each architecture
needs. A kernel option that loses a dependency stops the build, and so does
anything Docker calls necessary. On the Intel Mac it boots to the agent in
about a third of a second, and builds in ten minutes.

To add an option, put it in the fragment it belongs to; the build says which
dependencies are missing, all at once.

## Building

The scripts run in the container, on any machine with Docker; the kernel
takes about ten minutes from scratch.

```bash
docker build -t hidecore-guest-build guest
docker run --rm -v hidecore-guest-build:/build -v "$PWD/guest:/guest" hidecore-guest-build /guest/build-kernel.sh x86_64 /guest/out/x86_64
docker run --rm -v hidecore-guest-build:/build -v "$PWD:/src:ro" -v "$PWD/guest/out:/out" hidecore-guest-build /src/guest/build-initramfs.sh x86_64 /out/x86_64
```

Use `arm64` for Apple silicon. To boot the result without
Virtualization.framework:

```bash
docker run --rm -v "$PWD/guest:/guest:ro" hidecore-guest-build /guest/boot-test.sh x86_64 /guest/out/x86_64
```

The output in `guest/out/<arch>/` is what the spike boots. The
[Guest workflow](../.github/workflows/guest.yml) builds and boots both
architectures on every change here, on Linux runners, and keeps them as
artifacts for 14 days.
