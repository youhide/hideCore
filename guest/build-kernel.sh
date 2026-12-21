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
scripts/kconfig/merge_config.sh -m -O "$build" "$build/.config" "$here/kernel/hidecore.config" >/dev/null
make -s O="$build" ARCH=$karch CROSS_COMPILE=$cross olddefconfig
# Every line of the fragment must have survived: a dropped option means a
# missing dependency.
grep -E '^CONFIG_' "$here/kernel/hidecore.config" | while read -r line; do
  grep -qx "$line" "$build/.config" || { echo "kernel config lost: $line" >&2; exit 1; }
done
make -s O="$build" ARCH=$karch CROSS_COMPILE=$cross -j"$(nproc)" "$(basename $image)"
cp "$build/$image" "$out/kernel"
cp "$build/.config" "$out/kernel.config"
echo "kernel $version for $arch: $out/kernel"
