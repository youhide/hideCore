#!/bin/sh
# Boots the guest in QEMU and waits for the agent to start: the check that
# an architecture's kernel and initramfs work, on a machine that cannot run
# Virtualization.framework (CI, or an Intel Mac for arm64). QEMU's q35 and
# virt machines are close to Virtualization.framework's Intel and Apple
# silicon platforms: ACPI and an ICH9 on one, a device tree, ECAM PCI and a
# GICv3 on the other, with the same modern virtio-pci devices.
# Usage: boot-test.sh x86_64|arm64 DIR (DIR holds kernel and initramfs)
set -eu
arch=$1
dir=$2
log=$(mktemp)
errors=$(mktemp)
trap 'rm -f "$log" "$errors"' EXIT

case $arch in
  x86_64) qemu="qemu-system-x86_64 -M q35" ;;
  arm64) qemu="qemu-system-aarch64 -M virt,gic-version=3" ;;
  *) echo "unknown architecture $arch" >&2; exit 1 ;;
esac

begin=$(date +%s)
# shellcheck disable=SC2086
timeout 120 $qemu -cpu max -smp 2 -m 1024 \
  -display none -monitor none -serial none -nic none -no-reboot \
  -kernel "$dir/kernel" -initrd "$dir/initramfs" \
  -append "console=hvc0 panic=-1" \
  -device virtio-serial-pci -chardev "file,id=console,path=$log" \
  -device virtconsole,chardev=console \
  -device virtio-rng-pci 2>"$errors" &
qemu_pid=$!

while kill -0 "$qemu_pid" 2>/dev/null; do
  if grep -q "hidecore-guest: listening" "$log"; then
    kill "$qemu_pid"
    echo "$arch boots: the agent started after $(( $(date +%s) - begin )) s (QEMU, emulated)"
    exit 0
  fi
  sleep 1
done
echo "$arch did not boot; its console:" >&2
cat "$log" "$errors" >&2
exit 1
