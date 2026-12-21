#!/bin/sh
# Builds the agent and packs it as the guest's initramfs, inside
# guest/Dockerfile's image, with the repository at /src.
# Usage: build-initramfs.sh x86_64|arm64 OUT_DIR
set -eu
arch=$1
out=$2
case $arch in
  x86_64) target=x86_64-unknown-linux-musl ;;
  arm64)
    target=aarch64-unknown-linux-musl
    export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=aarch64-linux-gnu-gcc
    ;;
  *) echo "unknown architecture $arch" >&2; exit 1 ;;
esac

export CARGO_TARGET_DIR=/build/target
cd /src
cargo build --locked --release -p hidecore-guest --target $target

root=/build/initramfs-$arch
rm -rf "$root"
mkdir -p "$root/dev" "$root/proc" "$root/sys" "$root/run" "$root/tmp" "$root/mnt" "$out"
cp "$CARGO_TARGET_DIR/$target/release/hidecore-guest" "$root/init"
# The kernel opens /dev/console before devtmpfs exists.
mknod -m 600 "$root/dev/console" c 5 1
(cd "$root" && find . | sort | cpio -o -H newc --quiet --reproducible) | gzip -9n > "$out/initramfs"
echo "initramfs for $arch: $out/initramfs ($(wc -c < "$out/initramfs") bytes)"

# An empty ext4 data disk, sparse, for the M1 spike's disk tests.
rm -f "$out/disk.img"
truncate -s 8G "$out/disk.img"
mkfs.ext4 -q -F -L hidecore-data "$out/disk.img"
