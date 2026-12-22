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
# A tree with other patches than these starts over. What they leave alone keeps
# the dates of the archive, and is not compiled again.
patches=$(cat "$here"/kernel/patches/*.patch | sha256sum | cut -d' ' -f1)
if [ "$(cat "$src/.hidecore-patches" 2>/dev/null)" != "$patches" ]; then
  cd /build
  rm -rf "$src"
  curl -sSfLO "https://cdn.kernel.org/pub/linux/kernel/v$major.x/linux-$version.tar.xz"
  curl -sSfL "https://cdn.kernel.org/pub/linux/kernel/v$major.x/sha256sums.asc" \
    | grep " linux-$version.tar.xz\$" | sha256sum -c -
  tar -xf "linux-$version.tar.xz"
  for patch in "$here"/kernel/patches/*.patch; do
    patch -d "$src" -p1 --forward --fuzz=0 < "$patch"
  done
  echo "$patches" > "$src/.hidecore-patches"
fi

case $arch in
  x86_64) karch=x86; image=arch/x86/boot/bzImage; cross= ;;
  arm64) karch=arm64; image=arch/arm64/boot/Image; cross=aarch64-linux-gnu- ;;
  *) echo "unknown architecture $arch" >&2; exit 1 ;;
esac

build=/build/kernel-$arch
mkdir -p "$build"
cd "$src"
# Nothing but what the fragments ask for: the common one, then the
# architecture's own.
cat "$here/kernel/hidecore.config" "$here/kernel/hidecore-$arch.config" > "$build/fragments.config"
make -s O="$build" ARCH=$karch CROSS_COMPILE=$cross KCONFIG_ALLCONFIG="$build/fragments.config" allnoconfig
# Every option of the fragments, set or unset, must have survived: a changed
# one means a missing dependency or a default that won.
lost=$(grep -E '^(CONFIG_|# CONFIG_.* is not set$)' "$build/fragments.config" \
  | while read -r line; do grep -qx "$line" "$build/.config" || echo "  $line"; done)
if [ -n "$lost" ]; then
  echo "kernel options lost (a dependency is missing):" >&2
  echo "$lost" >&2
  exit 1
fi
# And Docker must find everything it needs.
"$here/check-docker.sh" "$build/.config"

make -s O="$build" ARCH=$karch CROSS_COMPILE=$cross -j"$(nproc)" "$(basename $image)"
cp "$build/$image" "$out/kernel"
cp "$build/.config" "$out/kernel.config"
echo "kernel $version for $arch: $out/kernel"
