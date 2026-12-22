#!/bin/sh
# Builds pasta, which carries the network of hideCore's box on Linux (ADR 0028),
# static, inside guest/Dockerfile's image. It is part of passt; its sources are
# checked against the pinned checksum.
# Usage: build-pasta.sh x86_64|arm64 OUT_DIR
set -eu
arch=$1
out=$2
here=$(cd "$(dirname "$0")" && pwd)
. "$here/versions"

case $arch in
  x86_64) alpine_arch=x86_64 ;;
  arm64) alpine_arch=aarch64 ;;
  *) echo "unknown architecture $arch" >&2; exit 1 ;;
esac
build=${BUILD_DIR:-/build}/pasta-$arch
rm -rf "$build"
mkdir -p "$build/src" "$build/root" "$out"

archive=${BUILD_DIR:-/build}/passt-$PASST.tar.gz
[ -f "$archive" ] || curl -sSfL -o "$archive" \
  "https://passt.top/passt/snapshot/passt-$PASST.tar.gz"
echo "$PASST_SHA256  $archive" | sha256sum -c - >/dev/null
tar -xzf "$archive" -C "$build/src" --strip-components=1

# musl and the kernel's headers for the target, from Alpine, every package's
# signature checked: a static program has its C library in it, and this one is in
# the base image too. And what clang calls for that a processor cannot do itself.
apk.static --quiet --root "$build/root" --arch "$alpine_arch" --initdb --no-cache --no-scripts \
  --keys-dir "${APK_KEYS:-/usr/share/apk/keys}/$alpine_arch" \
  --repository "https://dl-cdn.alpinelinux.org/alpine/v$ALPINE/main" \
  add musl-dev linux-headers compiler-rt
lib=$build/root/usr/lib
builtins=$(find "$lib" -name "libclang_rt.builtins*.a")

# One program with an address of its own at each start. Everything it links is
# named: nothing of this image gets in.
cc="clang --target=$alpine_arch-alpine-linux-musl --sysroot=$build/root"
flags="-static-pie -nostdlib -fuse-ld=lld -Werror=implicit-function-declaration -Wno-sign-compare -Wno-unknown-attributes"
libraries="$lib/rcrt1.o $lib/crti.o $lib/libc.a $builtins $lib/crtn.o"
make -C "$build/src" CC="$cc" VERSION="$PASST" CFLAGS="$flags" LDFLAGS="$libraries" passt
[ "$arch" != x86_64 ] ||
  make -C "$build/src" CC="$cc" VERSION="$PASST" CFLAGS="$flags" LDFLAGS="$libraries" passt.avx2

# By this name it is pasta, and by the other passt.
for program in "$build/src/passt" "$build/src/passt.avx2"; do
  [ -f "$program" ] || continue
  name=pasta${program##*/passt}
  llvm-strip -o "$out/$name" "$program"
done
ls -l "$out"/pasta*
