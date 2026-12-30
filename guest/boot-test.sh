#!/bin/sh
# Boots the guest in QEMU and waits for the agent and then the Docker engine
# to start: the check that an architecture's kernel and base image work, on
# a machine that cannot run Virtualization.framework (CI, or an Intel Mac
# for arm64). QEMU's q35 and virt machines are close to
# Virtualization.framework's Intel and Apple silicon platforms: ACPI and an
# ICH9 on one, a device tree, ECAM PCI and a GICv3 on the other, with the
# same modern virtio-pci devices.
# Usage: boot-test.sh x86_64|arm64 DIR (DIR holds kernel and base.img)
set -eu
arch=$1
dir=$2
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
log=$work/console.log
errors=$work/errors.log
: > "$log"

case $arch in
  x86_64) qemu="qemu-system-x86_64 -M q35" ;;
  arm64) qemu="qemu-system-aarch64 -M virt,gic-version=3" ;;
  *) echo "unknown architecture $arch" >&2; exit 1 ;;
esac

# A new data disk, blank and sparse, as the daemon makes it: the guest
# formats it.
truncate -s 4G "$work/data.img"
# The machines' disk as it is once there was a machine, and smaller than its
# device: the guest mounts and grows it (ADR 0037).
truncate -s 1G "$work/machines.img"
mkfs.xfs -q "$work/machines.img"
truncate -s 4G "$work/machines.img"

begin=$(date +%s)
# The base image is the first disk (vda), the data disk the second (vdb), and
# the machines' the third (vdc).
# shellcheck disable=SC2086
timeout 300 $qemu -cpu max -smp 2 -m 2048 \
  -display none -monitor none -serial none -no-reboot \
  -kernel "$dir/kernel" \
  -append "console=hvc0 panic=-1 root=/dev/vda rootfstype=erofs ro hidecore.machines=/dev/vdc" \
  -drive "file=$dir/base.img,if=none,id=base,format=raw,readonly=on" \
  -device virtio-blk-pci,drive=base \
  -drive "file=$work/data.img,if=none,id=data,format=raw,discard=unmap" \
  -device virtio-blk-pci,drive=data \
  -drive "file=$work/machines.img,if=none,id=machines,format=raw,discard=unmap" \
  -device virtio-blk-pci,drive=machines \
  -nic user,model=virtio-net-pci \
  -device virtio-serial-pci -chardev "file,id=console,path=$log" \
  -device virtconsole,chardev=console \
  -device virtio-rng-pci 2>"$errors" &
qemu_pid=$!

agent=
while kill -0 "$qemu_pid" 2>/dev/null; do
  if [ -z "$agent" ] && grep -q "listening on ports" "$log"; then
    agent=$(( $(date +%s) - begin ))
  fi
  if grep -q "the Docker engine is up" "$log"; then
    kill "$qemu_pid"
    grep -q "the machines' disk is larger now" "$log" || break
    echo "$arch boots (QEMU, emulated): the agent after $agent s;" \
      "$(grep -o "the Docker engine is up.*" "$log")"
    exit 0
  fi
  sleep 1
done
echo "$arch did not boot to a running Docker engine and a machines' disk; its console:" >&2
cat "$log" "$errors" >&2
exit 1
