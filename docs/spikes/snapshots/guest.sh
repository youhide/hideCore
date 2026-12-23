#!/bin/bash
# The guest's kernel in QEMU, emulated: yes or no, and sizes, no times.
# guest.sh KERNEL GUEST: KERNEL has XFS and thin provisioning built in
# (kernel.sh), GUEST is a folder with a release's own `kernel` and `base.img`.
# - What a hideCore that knows only ext4 does with a data disk that is XFS.
# - Whether space comes back to the host's file: a tree, its clone and its deletion on
#   XFS, and ext4 on a thin volume with a snapshot.
set -euo pipefail
: "${WORK:?}"; kernel=$1 guest=$2; w=$WORK/guest; rm -rf "$w"; mkdir -p "$w/root"
qemu() { # CONSOLE SECONDS KERNEL ARGUMENTS DISK…
  local console=$1 most=$2 k=$3 args=$4 drives=(); shift 4
  for d in "$@"; do drives+=(-drive "file=$d,if=virtio,format=raw,discard=unmap"); done
  timeout "$most" qemu-system-x86_64 -M q35 -cpu max -smp 2 -m 1024 -display none -monitor none \
    -serial none -no-reboot -kernel "$k" -append "$args" "${drives[@]}" \
    -device virtio-serial-pci -chardev "file,id=c,path=$console" -device virtconsole,chardev=c \
    -nic user,model=virtio-net-pci -device virtio-rng-pci || true
}
xfs_disk() { truncate -s 4G "$1"; mkfs.xfs -q -K "$1"; }

xfs_disk "$w/data.img"; before=$(sha256sum < "$w/data.img")
qemu "$w/old" 40 "$guest/kernel" "console=hvc0 panic=-1 root=/dev/vda rootfstype=erofs ro" "$guest/base.img" "$w/data.img"
echo "== a release with an XFS disk as its data disk"
grep -aiE 'data disk|environment|kept|Docker engine' "$w/old" | head
[ "$before" = "$(sha256sum < "$w/data.img")" ] && echo "the disk is as it was"

r=$w/root; mkdir -p "$r"/{bin,dev,proc,sys,x,b,t,lib64,etc}
cp /bin/busybox "$r/bin/"; for c in sh mount umount cp dd rm sync sleep mkdir poweroff echo cat head sed grep blockdev; do ln -s busybox "$r/bin/$c"; done
for p in dmsetup mkfs.ext4; do
  p=$(command -v $p); cp "$p" "$r/bin/"
  ldd "$p" | grep -o '/[^ ]*' | while read -r l; do mkdir -p "$r$(dirname "$l")"; cp -Ln "$l" "$r$l" 2>/dev/null || true; done
done
cat > "$r/init" <<'I'
#!/bin/sh
export PATH=/bin
mount -t proc p /proc; mount -t sysfs s /sys; mount -t devtmpfs d /dev 2>/dev/null; mkdir -p /dev/mapper /run
sizes() { echo "SIZE $1"; sleep 4; }
work() { # FOLDER CLONE-COMMAND
  dd if=/dev/urandom of=$1/m/f bs=1M count=200 2>/dev/null; sync; sizes "$1: 200 MiB written"
  eval "$2" && echo "SAID $1: cloned"; dd if=/dev/urandom of=$1/m/f bs=1M count=50 conv=notrunc 2>/dev/null; sync; sizes "$1: a snapshot, and 50 MiB of it changed"
}
mount -t xfs -o noatime,discard /dev/vdb /x && mkdir /x/m && work /x "cp -a --reflink=always /x/m /x/s"
rm -rf /x/m; sync; sizes "/x: the machine deleted"; rm -rf /x/s; sync; sleep 5; sync; sizes "/x: the snapshot too"; umount /x
n=$(blockdev --getsz /dev/vdd)
dmsetup create pool --table "0 $n thin-pool /dev/vdc /dev/vdd 128 0 1 skip_block_zeroing" && dmsetup message pool 0 "create_thin 0" &&
dmsetup mknodes; dmsetup create one --table "0 6291456 thin /dev/mapper/pool 0" && dmsetup mknodes
mkfs.ext4 -q -E nodiscard /dev/mapper/one; mount -t ext4 -o noatime,discard /dev/mapper/one /t && mkdir /t/m && 
work /t "dmsetup suspend one && dmsetup message pool 0 'create_snap 1 0'; dmsetup resume one"
rm -rf /t/m; sync; sleep 3; sizes "/t: the machine's files deleted, the snapshot kept"
umount /t; dmsetup remove one; dmsetup message pool 0 "delete 0"; dmsetup message pool 0 "delete 1"; sync; sizes "/t: both volumes deleted"
echo "SAID end"; poweroff -f
I
chmod +x "$r/init"; truncate -s 200M "$w/root.img"; mkfs.ext4 -q -d "$r" "$w/root.img"
xfs_disk "$w/xfs.img"; truncate -s 4G "$w/thin.img"; truncate -s 64M "$w/meta.img"
echo "== the guest's kernel with the candidates: MiB on the host"
qemu "$w/new" 110 "$kernel" "console=hvc0 panic=-1 root=/dev/vda rootfstype=ext4 rw init=/init" "$w/root.img" "$w/xfs.img" "$w/meta.img" "$w/thin.img" & q=$!
shown=0
while kill -0 $q 2>/dev/null; do
  now=$(grep -ac SIZE "$w/new" 2>/dev/null || true)
  if [ "${now:-0}" -gt "$shown" ]; then
    sleep 2; line=$(grep -a SIZE "$w/new" | sed -n "$((shown + 1))p" | tr -d '\r'); shown=$((shown + 1))
    case $line in *"/x"*) f=xfs ;; *) f=thin ;; esac
    echo "${line#SIZE }: $(($(stat -c %b "$w/$f.img") / 2048))"
  fi
  sleep 0.3
done
grep -aE 'SAID|rror|not found|anic|mount:' "$w/new" | tr -d '\r' | head -20
rm -rf "$w"
