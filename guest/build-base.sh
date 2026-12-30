#!/bin/sh
# Builds the guest's base image (ADR 0011) inside guest/Dockerfile's image,
# with the repository at /src. The data disk is not built: the daemon makes
# it empty and the guest formats it.
# Usage: build-base.sh x86_64|arm64 OUT_DIR
set -eu
arch=$1
out=$2
here=$(cd "$(dirname "$0")" && pwd)
. "$here/versions"

case $arch in
  x86_64) target=x86_64-unknown-linux-musl; alpine_arch=x86_64 ;;
  arm64)
    target=aarch64-unknown-linux-musl; alpine_arch=aarch64
    export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=aarch64-linux-gnu-gcc
    ;;
  *) echo "unknown architecture $arch" >&2; exit 1 ;;
esac
mkdir -p "$out"

# The agent.
export CARGO_TARGET_DIR=/build/target
(cd /src && cargo build --locked --release -p hidecore-guest --target $target)

# Alpine's userland, every package's signature checked.
root=/build/base-$arch
rm -rf "$root"
mkdir -p "$root"
mirror=https://dl-cdn.alpinelinux.org/alpine/v$ALPINE
# No install scripts: they would run the target's binaries, which an x86_64
# host cannot for arm64. What they do that the guest needs is done below.
# git and ssh are for BuildKit's git sources (`docker build https://…git`,
# `git@…`), which it fetches with the system's git. QEMU runs the other
# architecture's images (ADR 0014): static, with its binfmt rule. GNU's tar
# copies volumes (ADR 0044): busybox's knows no attributes and no holes.
# `kubectl port-forward` goes through socat, which cri-dockerd runs (ADR 0038).
case $alpine_arch in
  x86_64) foreign=qemu-aarch64 ;;
  aarch64) foreign=qemu-x86_64 ;;
esac
apk.static --quiet --root "$root" --arch "$alpine_arch" --initdb --no-cache --no-scripts \
  --keys-dir "/usr/share/apk/keys/$alpine_arch" \
  --repository "$mirror/main" --repository "$mirror/community" \
  add alpine-baselayout busybox busybox-binsh ca-certificates-bundle e2fsprogs git iproute2-minimal \
  iptables musl \
  openssh-client-default socat tar xfsprogs "$foreign"
cp -r "/usr/share/apk/keys/$alpine_arch/." "$root/etc/apk/keys/"
# busybox's applets, from the list its package ships.
while read -r applet; do
  [ -e "$root/$applet" ] || [ -L "$root/$applet" ] || ln -s /bin/busybox "$root/$applet"
done < "$root/etc/busybox-paths.d/busybox"
# The compositor, for the windows of Linux programs on a Mac (ADR 0040). It has Alpine's
# libxkbcommon inside: nothing of that package is in the image.
xkb=/build/xkb-$arch
rm -rf "$xkb"
mkdir -p "$xkb"
apk.static --quiet --root "$xkb" --arch "$alpine_arch" --initdb --no-cache --no-scripts \
  --keys-dir "/usr/share/apk/keys/$alpine_arch" \
  --repository "$mirror/main" --repository "$mirror/community" \
  add libxkbcommon-static
(cd /src && cargo rustc --locked --release -p hidecore-compositor --bin hidecore-compositor \
  --target $target -- -L "native=$xkb/usr/lib")
# What X11 programs need besides (ADR 0040, 6).
"$here/build-x11.sh" "$arch" "/build/x11-$arch-out"
x11=$root/usr/libexec/x11
mkdir -p "$x11"
for program in Xwayland xkbcomp xwayland-satellite; do
  install -m 755 "/build/x11-$arch-out/$program" "$x11/"
done
cp -r "$here/x11/bin" "$here/x11/xkb" "$x11/"
# Record exactly what went in.
awk -F: '/^P:/ {p=$2} /^V:/ {print p "-" $2}' "$root/lib/apk/db/installed" | sort > "$out/base.packages"

# Docker's static release, checked against the pinned checksum.
tarball=/build/docker-$DOCKER-$alpine_arch.tgz
[ -f "$tarball" ] || curl -sSfL -o "$tarball" \
  "https://download.docker.com/linux/static/stable/$alpine_arch/docker-$DOCKER.tgz"
eval "sum=\$DOCKER_SHA256_$alpine_arch"
echo "$sum  $tarball" | sha256sum -c - >/dev/null
# Everything but the CLI, which runs on the host.
tar -xzf "$tarball" -C "$root/usr/local/bin" --strip-components=1 --exclude docker/docker
echo "docker-$DOCKER (static)" >> "$out/base.packages"

# The agent is the init.
install -m 755 "$CARGO_TARGET_DIR/$target/release/hidecore-guest" "$root/sbin/hidecore-guest"
ln -sf hidecore-guest "$root/sbin/init"
install -m 755 "$CARGO_TARGET_DIR/$target/release/hidecore-compositor" \
  "$root/usr/bin/hidecore-compositor"
# The same binary is dockerd's runtime (ADR 0017).
ln -s ../../../sbin/hidecore-guest "$root/usr/local/bin/hidecore-runtime"
# Mount points the agent needs on a read-only root.
mkdir -p "$root/mnt/data" "$root/mnt/machines" "$root/sys/fs/cgroup"
# What `docker info` and programs in the guest see as the system.
rm -f "$root/etc/os-release" "$root/usr/lib/os-release"
cat > "$root/usr/lib/os-release" <<EOF
NAME="hideCore"
ID=hidecore
ID_LIKE=alpine
VERSION_ID=$(sed -n 's/^version = "\(.*\)"/\1/p' "$here/../Cargo.toml" | head -1)
PRETTY_NAME="hideCore"
HOME_URL="https://github.com/youhide/hideCore"
EOF
ln -s ../usr/lib/os-release "$root/etc/os-release"
# DNS: udhcpc replaces the file on /run, which the VM and every environment
# see through the same link.
ln -sf /run/network/resolv.conf "$root/etc/resolv.conf"
mkdir -p "$root/etc/udhcpc"
echo 'RESOLV_CONF="/run/network/resolv.conf"' > "$root/etc/udhcpc/udhcpc.conf"

# When it was built is nobody's business.
rm -f "$root/var/log/apk.log"

# What each file is under, and the sources that asks for (ADR 0025). A file
# nobody answers for ends the build.
(cd /src && cargo build --locked --release -p hidecore-licenses)
rm -rf "$out/sources"
(cd /src && "$CARGO_TARGET_DIR/release/hidecore-licenses" --cache /build/licenses \
  --sources "$out/sources" guest "$root" --kernel guest/kernel \
  --kernel-script guest/build-kernel.sh --alpine "$ALPINE" --docker "$DOCKER" \
  --x11 "/build/x11-$arch/src" --target "$target" --out "$out")

rm -f "$out/base.img"
mkfs.erofs --quiet -zlz4hc -T0 --all-root "$out/base.img" "$root"
echo "base image for $arch: $out/base.img ($(du -h "$out/base.img" | cut -f1))"
