#!/bin/sh
# Boots the guest in QEMU, and gives it USB serial adapters that hideCore makes
# up (ADR 0046), over vsock. Two tries:
# - Its kernel alone, with usb-test.c as the only program: that Linux's driver
#   and crates/hidecore-usb understand each other, and that a port which nobody
#   reads stops nothing else in the VM.
# - The whole guest, with a test of the daemon's: that a port has its name, and
#   leaves Linux by itself when the daemon goes.
# No workflow runs it: it is for a change to that crate, to the agent's usb.rs
# or to the kernel. It needs QEMU, mkfs.erofs, a C compiler for the guest's
# processor (for another one than this computer's, gcc's with the usual prefix)
# and vhost-device-vsock (`cargo install vhost-device-vsock`).
# Usage: usb-test.sh x86_64|arm64 DIR (DIR holds kernel and base.img)
set -eu
arch=$1
dir=$2
here=$(cd "$(dirname "$0")" && pwd)
manifest=$here/../Cargo.toml

case $arch in
  x86_64) machine="qemu-system-x86_64 -M q35"; gcc=x86_64-linux-gnu-gcc ;;
  arm64) machine="qemu-system-aarch64 -M virt,gic-version=3"; gcc=aarch64-linux-gnu-gcc ;;
  *) echo "unknown architecture $arch" >&2; exit 1 ;;
esac

work=$(mktemp -d)
pids=
# shellcheck disable=SC2086
trap 'kill $pids 2>/dev/null || true; rm -rf "$work"' EXIT

# boot BASE LOG [ARGS…]: the kernel with this base image, and with vsock's
# connections at $work/vsock. It goes on behind the script, as $qemu.
boot() {
  base=$1 log=$2
  shift 2
  rm -f "$work/vhost" "$work/vsock"
  vhost-device-vsock --vm "guest-cid=3,uds-path=$work/vsock,socket=$work/vhost" \
    > "$work/vhost.log" 2>&1 &
  pids="$pids $!"
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    [ -S "$work/vhost" ] && break
    sleep 1
  done
  # shellcheck disable=SC2086
  timeout 600 $machine,memory-backend=memory -cpu max -smp 2 -m 1536 \
    -object memory-backend-memfd,id=memory,size=1536M,share=on \
    -display none -monitor none -serial none -no-reboot \
    -kernel "$dir/kernel" \
    -append "console=hvc0 panic=-1 root=/dev/vda rootfstype=erofs ro" \
    -drive "file=$base,if=none,id=base,format=raw,readonly=on" \
    -device virtio-blk-pci,drive=base "$@" \
    -device virtio-serial-pci -chardev "file,id=console,path=$log" \
    -device virtconsole,chardev=console -device virtio-rng-pci \
    -chardev "socket,id=vsock,path=$work/vhost" \
    -device vhost-user-vsock-pci,chardev=vsock 2> "$work/errors.log" &
  qemu=$!
  pids="$pids $qemu"
}

failed() {
  echo "$arch: $1; what the console and the others said:" >&2
  cat "$work"/*.log >&2
  exit 1
}

echo "The kernel and the adapter:"
mkdir -p "$work/root/dev" "$work/root/proc" "$work/root/sys" "$work/root/sbin"
"${CC:-$gcc}" -O2 -Wall -static -pthread -o "$work/root/sbin/init" "$here/usb-test.c"
mkfs.erofs --quiet "$work/base.img" "$work/root"
cargo build --quiet --manifest-path "$manifest" -p hidecore-usb --example made-up
target=$(cargo metadata --format-version 1 --no-deps --manifest-path "$manifest" |
  sed 's/.*"target_directory":"\([^"]*\)".*/\1/')
"$target/debug/examples/made-up" "$work/vsock" > "$work/adapter.log" 2>&1 &
pids=$!
boot "$work/base.img" "$work/console.log" -nic none
wait "$qemu" || true

grep "usb-test: " "$work/console.log" || failed "it did not start"
grep -q "usb-test: all is well" "$work/console.log" || failed "it did not come to its end"
! grep -q "usb-test: FAILED" "$work/console.log" || failed "it failed"
# What the driver told the adapter, against what the program asked for.
for told in "speed: 921600, bits: 8, parity: None, stop: Two, dtr: true, rts: true" \
  "dtr: false, rts: false" "dtr: false, rts: true" "hold true" "hold false" \
  "Stuck is let go of"; do
  grep -q "$told" "$work/adapter.log" || failed "the adapter was not told \"$told\""
done

echo "The whole guest and the daemon:"
truncate -s 4G "$work/data.img"
boot "$dir/base.img" "$work/guest.log" -nic user,model=virtio-net-pci \
  -drive "file=$work/data.img,if=none,id=data,format=raw,discard=unmap" \
  -device virtio-blk-pci,drive=data
for _ in $(seq 120); do
  grep -q "listening on" "$work/guest.log" 2>/dev/null && break
  sleep 1
done
HIDECORE_TEST_VSOCK=$work/vsock cargo test --quiet --manifest-path "$manifest" \
  -p hidecore-daemon usb::guest_tests -- --ignored --test-threads 1 || failed "the test failed"
echo "all is well"
