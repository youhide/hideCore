#!/bin/sh
# Builds the guest kernel for one architecture, inside guest/Dockerfile's
# image. Usage: build-kernel.sh x86_64|arm64 OUT_DIR
set -eu
arch=$1
out=$2
here=$(cd "$(dirname "$0")" && pwd)
version=$(cat "$here/kernel/version")
major=${version%%.*}
src=/build/linux-$version

mkdir -p /build "$out"
if [ ! -d "$src" ]; then
  cd /build
  curl -sSfLO "https://cdn.kernel.org/pub/linux/kernel/v$major.x/linux-$version.tar.xz"
  curl -sSfL "https://cdn.kernel.org/pub/linux/kernel/v$major.x/sha256sums.asc" \
    | grep " linux-$version.tar.xz\$" | sha256sum -c -
  tar -xf "linux-$version.tar.xz"
fi

case $arch in
  x86_64) karch=x86; image=arch/x86/boot/bzImage; cross= ;;
  arm64) karch=arm64; image=arch/arm64/boot/Image; cross=aarch64-linux-gnu- ;;
  *) echo "unknown architecture $arch" >&2; exit 1 ;;
esac

build=/build/kernel-$arch
mkdir -p "$build"
cd "$src"
make -s O="$build" ARCH=$karch CROSS_COMPILE=$cross defconfig
# The common fragment, then the architecture's own, if it has one.
fragments="$here/kernel/hidecore.config"
[ -f "$here/kernel/hidecore-$arch.config" ] && fragments="$fragments $here/kernel/hidecore-$arch.config"
scripts/kconfig/merge_config.sh -m -O "$build" "$build/.config" $fragments >/dev/null
make -s O="$build" ARCH=$karch CROSS_COMPILE=$cross olddefconfig
# Every option of the fragments, set or unset, must have survived: a changed
# one means a missing dependency or a default that won.
cat $fragments | grep -E '^(CONFIG_|# CONFIG_.* is not set$)' | while read -r line; do
  grep -qx "$line" "$build/.config" || { echo "kernel config lost: $line" >&2; exit 1; }
done
make -s O="$build" ARCH=$karch CROSS_COMPILE=$cross -j"$(nproc)" "$(basename $image)"
cp "$build/$image" "$out/kernel"
cp "$build/.config" "$out/kernel.config"
echo "kernel $version for $arch: $out/kernel"
