# The guest

What runs inside hideCore's VM ([ADR 0011](../docs/adr/0011-the-guest-system-image.md)):
a Linux kernel and a read-only base image, booted as the root, whose
`/sbin/init` is `hidecore-guest`, the agent that serves the host over vsock.
The agent lays a tmpfs over the base image, formats the data disk on first
boot, brings the network up and runs the docker environment, a system
container where `dockerd` keeps its state on the data disk.

| File | What |
|---|---|
| `kernel/version` | The kernel release (an LTS) |
| `kernel/hidecore.config` | Every option the guest has, on any architecture, over `allnoconfig` |
| `kernel/hidecore-<arch>.config` | The options one architecture adds |
| `kernel/patches/` | What we change in the kernel, each with its reason |
| `versions` | Alpine's release, Docker's with the checksums of its static builds, and passt's |
| `Dockerfile` | The build environment: compilers, cross toolchain, Rust with musl, Alpine's `apk.static` and keys, `mkfs.erofs`, QEMU |
| `build-kernel.sh` | Downloads and verifies the kernel, configures it, checks every option survived and Docker's needs, builds it |
| `check-docker.sh` | Checks a kernel configuration with Moby's own `check-config.sh`, pinned |
| `build-base.sh` | Builds the agent statically and the base image: Alpine's userland, Docker's static binaries, the agent |
| `build-x11.sh` | Builds what gives X11 programs their windows, static, from sources pinned in `crates/hidecore-licenses/known.toml`: Xwayland, xwayland-satellite and xkbcomp ([ADR 0040](../docs/adr/0040-linux-programs-have-windows-of-the-computer-s.md), 6) |
| `x11/` | How the X server is started, and the keyboard layout it starts with. The programs' own come from the Mac |
| `build-pasta.sh` | Builds `pasta` statically for either processor: what carries the network on Linux, where there is no VM ([ADR 0028](../docs/adr/0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md)) |
| `build-wsl.sh` | Makes what Windows gives WSL: the distribution, and the base system unpacked ([ADR 0033](../docs/adr/0033-on-windows-the-box-runs-in-a-wsl-distribution.md)) |
| `boot-test.sh` | Boots the kernel and base image in QEMU with a new data disk and a machines' disk that is to grow, and waits for the Docker engine to answer |
| `usb-test.sh` | Boots the guest in QEMU and gives it the serial adapter that `hidecore-usb` makes up ([ADR 0046](../docs/adr/0046-usb-devices-by-the-system-s-own-way.md)). Run by hand: no workflow does |

## The kernel

It is built up from nothing (`allnoconfig`) rather than trimmed from
`defconfig`: only Virtualization.framework's devices (modern virtio over
PCI), what the agent and Docker use, what programs in containers expect of
Linux, and the platform each architecture needs. A kernel option that loses
a dependency stops the build, and so does anything Docker calls necessary.
On the Intel Mac it boots to the agent in about a third of a second, and
builds in ten minutes.

To add an option, put it in the fragment it belongs to; the build says which
dependencies are missing, all at once.

## The base image

EROFS, LZ4-compressed, about 129 MB, git and ssh included for BuildKit's
git sources, and the other architecture's static QEMU user emulator
([ADR 0014](../docs/adr/0014-other-architectures-through-binfmt-misc.md)). Every Alpine package comes from Alpine's
repositories with its signature checked, and Docker's static build with its
checksum from `versions`; `base.packages` lists what went in, with versions.
Alpine's install scripts do not run (they would run the target's binaries,
which an x86_64 host cannot do for arm64): what the guest needs of them,
busybox's links, is done by the script.

The image carries GPL and LGPL software (Linux, busybox, iptables, e2fsprogs, xfsprogs,
git, QEMU, glibc in Docker's static programs). `build-base.sh` writes down what
every file is under, in `licenses.json`, and puts the exact sources that asks for in
`sources/`, which goes with each release
([ADR 0025](../docs/adr/0025-licenses-are-read-from-what-is-packaged.md)). A file
nobody answers for ends the build. `kernel/patches/` is under the kernel's own
license, GPL-2.0-only.

## Building

The scripts run in the container, on any machine with Docker; the kernel
takes about ten minutes from scratch.

```bash
scripts/build-image.sh
docker run --rm -v hidecore-guest-build:/build -v "$PWD/guest:/guest" hidecore-guest-build /guest/build-kernel.sh x86_64 /guest/out/x86_64
docker run --rm -v hidecore-guest-build:/build -v "$PWD:/src:ro" -v "$PWD/guest/out:/out" hidecore-guest-build /src/guest/build-base.sh x86_64 /out/x86_64
```

Use `arm64` for Apple silicon. To boot the result without
Virtualization.framework:

```bash
docker run --rm -v "$PWD/guest:/guest:ro" hidecore-guest-build /guest/boot-test.sh x86_64 /guest/out/x86_64
```

The output in `guest/out/<arch>/` is what `hidecored --guest` and the spike
boot. The [Guest workflow](../.github/workflows/guest.yml) builds and boots
both architectures on every change here, on Linux runners, and keeps them as
artifacts for 14 days.
