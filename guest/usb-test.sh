#!/bin/sh
# Boots a guest kernel in QEMU and has it attach the USB serial adapter that
# crates/hidecore-usb makes up (ADR 0046), over vsock as the real guest does:
# the check that Linux's own driver and the adapter understand each other, and
# that a port which nobody reads stops nothing else in the VM.
# No workflow runs it: it is for a change to that crate, or to the kernel.
# It needs QEMU, mkfs.erofs, a C compiler for the guest's processor (for
# another one than this computer's, gcc's with the usual prefix) and
# vhost-device-vsock (`cargo install vhost-device-vsock`).
# Usage: usb-test.sh x86_64|arm64 KERNEL
set -eu
arch=$1
kernel=$2
here=$(cd "$(dirname "$0")" && pwd)

case $arch in
  x86_64) machine="qemu-system-x86_64 -M q35"; gcc=x86_64-linux-gnu-gcc ;;
  arm64) machine="qemu-system-aarch64 -M virt,gic-version=3"; gcc=aarch64-linux-gnu-gcc ;;
  *) echo "unknown architecture $arch" >&2; exit 1 ;;
esac

work=$(mktemp -d)
pids=
# shellcheck disable=SC2086
trap 'kill $pids 2>/dev/null || true; rm -rf "$work"' EXIT

mkdir -p "$work/root/dev" "$work/root/proc" "$work/root/sys"
"${CC:-$gcc}" -O2 -Wall -static -pthread -o "$work/root/init" "$here/usb-test.c"
mkfs.erofs --quiet "$work/base.img" "$work/root"
manifest=$here/../Cargo.toml
cargo build --quiet --manifest-path "$manifest" -p hidecore-usb --example made-up
target=$(cargo metadata --format-version 1 --no-deps --manifest-path "$manifest" |
  sed 's/.*"target_directory":"\([^"]*\)".*/\1/')

"$target/debug/examples/made-up" "$work/vsock" > "$work/adapter.log" 2>&1 &
pids=$!
vhost-device-vsock --vm "guest-cid=3,uds-path=$work/vsock,socket=$work/vhost" \
  > "$work/vhost.log" 2>&1 &
pids="$pids $!"
for _ in 1 2 3 4 5 6 7 8 9 10; do
  [ -S "$work/vhost" ] && [ -S "$work/vsock_5600" ] && break
  sleep 1
done

# shellcheck disable=SC2086
timeout 300 $machine,memory-backend=memory -cpu max -smp 2 -m 1024 \
  -object memory-backend-memfd,id=memory,size=1024M,share=on \
  -display none -monitor none -serial none -no-reboot -nic none \
  -kernel "$kernel" \
  -append "console=hvc0 panic=-1 root=/dev/vda rootfstype=erofs ro init=/init" \
  -drive "file=$work/base.img,if=none,id=base,format=raw,readonly=on" \
  -device virtio-blk-pci,drive=base \
  -device virtio-serial-pci -chardev "file,id=console,path=$work/console.log" \
  -device virtconsole,chardev=console \
  -chardev "socket,id=vsock,path=$work/vhost" \
  -device vhost-user-vsock-pci,chardev=vsock 2> "$work/errors.log" || true

# What the driver told the adapter, against what the program asked for.
told() { grep -q "$1" "$work/adapter.log" || { echo "the adapter was not told: $1" >&2; return 1; }; }
if grep "usb-test: " "$work/console.log" && grep -q "usb-test: all is well" "$work/console.log" &&
  ! grep -q "usb-test: FAILED" "$work/console.log" &&
  told "speed: 921600, bits: 8, parity: None, stop: Two, dtr: true, rts: true" &&
  told "dtr: false, rts: false" && told "dtr: false, rts: true" &&
  told "hold true" && told "hold false" &&
  told "Stuck is let go of"; then
  exit 0
fi
echo "$arch: the adapter does not work with this kernel; its console and the others' words:" >&2
cat "$work/console.log" "$work/adapter.log" "$work/errors.log" "$work/vhost.log" >&2
exit 1
