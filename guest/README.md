# The guest

What runs inside hideCore's VM: a Linux kernel and an initramfs whose `/init`
is `hidecore-guest`, the agent that serves the host over vsock.

| File | What |
|---|---|
| `kernel/version` | The kernel release (an LTS) |
| `kernel/hidecore.config` | Options merged over the architecture's `defconfig` |
| `kernel/hidecore-<arch>.config` | Options for one architecture, merged after it |
| `Dockerfile` | The build environment: compilers, cross toolchain, Rust with musl |
| `build-kernel.sh` | Downloads and verifies the kernel, configures it, checks every option survived, builds it |
| `build-initramfs.sh` | Builds the agent statically and packs it as `/init`; makes an empty ext4 data disk |

## Building

Both scripts run in the container, on any machine with Docker; the kernel
takes about half an hour from scratch.

```bash
docker build -t hidecore-guest-build guest
docker run --rm -v hidecore-guest-build:/build -v "$PWD/guest:/guest" hidecore-guest-build /guest/build-kernel.sh x86_64 /guest/out/x86_64
docker run --rm -v hidecore-guest-build:/build -v "$PWD:/src:ro" -v "$PWD/guest/out:/out" hidecore-guest-build /src/guest/build-initramfs.sh x86_64 /out/x86_64
```

Use `arm64` for Apple silicon. The output in `guest/out/<arch>/` is what the
spike boots. The [Guest workflow](../.github/workflows/guest.yml) builds both
architectures on every change here and keeps them as artifacts for 14 days.
