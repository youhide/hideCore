#!/bin/bash
# A full disk, in the guest's kernel, in QEMU. full.sh KERNEL. TOOLS is a folder with Alpine's
# busybox and xfsprogs/e2fsprogs, WORK a folder with room that has `full` (full.c) in it.
# - The file system is full: what a machine, a snapshot and a deletion still can.
# - It grows, with files in it.
# - The host is full, below a sparse disk: the guest's writes fail. For XFS and for ext4.
set -euo pipefail
: "${WORK:?}" "${TOOLS:?}"; kernel=$1; w=$WORK/full-run; rm -rf "$w"; mkdir -p "$w"
r=$w/root; mkdir -p "$r"/{dev,proc,sys,m,tmp}
# Without what is mounted there while cuts.py runs.
for d in bin sbin lib usr etc; do cp -a "$TOOLS/$d" "$r/"; done
cp "$WORK/full" "$r/bin/full"
for c in sh mount umount dd rm sync sleep mkdir cat ls df grep dmesg mv cp du seq poweroff tail blockdev touch sort uniq sed cksum cut timeout; do ln -sf busybox "$r/bin/$c"; done
cat > "$r/init" <<'I'
#!/bin/sh
export PATH=/bin:/sbin
mount -t proc p /proc; mount -t sysfs s /sys; mount -t devtmpfs d /dev 2>/dev/null; mount -t tmpfs t /tmp
exec > /dev/hvc0 2>&1
. /run.sh
poweroff -f
I
chmod +x "$r/init"
guest() { # SCRIPT DISK
  cp "$w/$1.sh" "$r/run.sh"; mkfs.erofs --quiet "$w/root.img" "$r"
  timeout 280 qemu-system-x86_64 -M q35 -cpu max -smp 2 -m 1024 -display none -monitor none -serial none -no-reboot -kernel "$kernel" \
    -append "console=hvc0 loglevel=1 panic=-1 root=/dev/vda rootfstype=erofs ro init=/init" \
    -drive "file=$w/root.img,if=none,id=root,format=raw,readonly=on" -device virtio-blk-pci,drive=root \
    -drive "file=$2,if=none,id=x,format=raw,discard=unmap,werror=report,rerror=report" -device virtio-blk-pci,drive=x \
    -device virtio-serial-pci -chardev stdio,id=c -device virtconsole,chardev=c | tr -d '\r'
}
FEATURES="-m crc=1,finobt=1,inobtcount=1,rmapbt=1,reflink=1,bigtime=1,metadir=0 -i sparse=1,nrext64=1,exchange=0 -n parent=0"
cat > "$w/inside.sh" <<I
mkfs.xfs -q -K $FEATURES /dev/vdb && mount -t xfs -o noatime,discard /dev/vdb /m && echo "SAID formatted: ok"
mkdir /m/a; for n in \$(seq 200); do dd if=/dev/urandom of=/m/a/\$n bs=64k count=16 2>/dev/null; done
dd if=/dev/urandom of=/m/a/db bs=1M count=64 2>/dev/null; dd if=/dev/urandom of=/m/a/own bs=1M count=8 2>/dev/null
mkdir /m/.s; for f in \$(ls /m/a); do full clone /m/a/\$f /m/.s/\$f clone; done | sort | uniq -c; sync; mv /m/.s /m/s; rm /m/s/own
dd if=/dev/zero of=/m/fill bs=1M 2>&1 | grep -c "No space" ; sync; while echo x >> /m/fill2 2>/dev/null; do :; done; df -m /m | tail -1
full over /m/a/own 0 200 "full: a file of its own, written in place"
full over /m/a/db 0 200 "full: 200 shared pages, written in place"
full over /m/a/db 200 8000 "full: 8,000 more of them"
mkdir /m/.t && echo "SAID full: a folder: ok"; for f in \$(ls /m/a); do full clone /m/a/\$f /m/.t/\$f "full: clone"; done 2>&1 | sort | uniq -c
full swap /m/a /m/s "full: the two folders exchanged"; full swap /m/a /m/s "full: and back"
rm -r /m/.t && echo "SAID full: the clone deleted: ok"
rm -r /m/s && echo "SAID full: the snapshot deleted: ok"; sync; df -m /m | tail -1
rm /m/fill /m/fill2; sync; full over /m/a/db 0 16384 "with room again: all of the database in place"; umount /m && echo "SAID unmounted: ok"
xfs_repair -n /dev/vdb >/tmp/o 2>&1 && echo "SAID the checker: ok" || { echo "SAID the checker: errors"; tail -20 /tmp/o; }
dmesg | grep -i xfs | tail -8
I
echo "== the file system is full"; truncate -s 700M "$w/a.img"; guest inside "$w/a.img" | grep -v "^$"
cat > "$w/grow.sh" <<'I'
mount -t xfs -o noatime,discard /dev/vdb /m && full grow /m /dev/vdb "grown while mounted" && full grow /m /dev/vdb "grown to what it is"; df -m /m | tail -1; ls /m/a | grep -c .; umount /m; xfs_repair -n /dev/vdb >/tmp/o 2>&1 && echo "SAID the checker: ok" || tail -20 /tmp/o
I
echo "== it grows, 700 MiB to 64 GiB"; truncate -s 64G "$w/a.img"; guest grow "$w/a.img" | grep -v "^$"; du -m "$w/a.img"
for case in "xfs large" "ext4 large" "xfs small" "ext4 small"; do
  fs=${case% *}; [ "$fs" = xfs ] && make="mkfs.xfs -q -K $FEATURES" || make="mkfs.ext4 -q -J size=128 -E nodiscard,assume_storage_prezeroed=1"
  cat > "$w/below.sh" <<I
$make /dev/vdb && mount -t $fs -o noatime,discard /dev/vdb /m || echo "SAID formatted: no"
mkdir /m/a; dd if=/dev/urandom of=/m/a/kept bs=1M count=20 2>/dev/null; sync; cksum /m/a/kept
[ ${case#* } = large ] && size=1M most=400 || { size=4k most=20000; dd if=/dev/urandom of=/m/a/most bs=1M count=195 2>/dev/null; sync; }
n=0; while [ \$n -lt \$most ]; do n=\$((n+1)); dd if=/dev/urandom of=/m/a/f\$n bs=\$size count=1 conv=fsync 2>/tmp/e || { echo "SAID file \$n: \$(grep -v records /tmp/e | tail -1)"; break; }; done
for n in 1 2 3; do touch /m/a/t\$n && sync -f /m/a/t\$n 2>&1; ls /m/a 2>&1 | grep -c .; sleep 2; done
dmesg | grep -i "$fs\|I/O" | cut -c1-170 | tail -12
echo "SAID space deleted: \$(rm /m/a/f1? 2>&1 | tail -1)"; sync; sleep 1
dd if=/dev/urandom of=/m/a/again bs=1M count=1 conv=fsync 2>&1 | tail -1; cksum /m/a/kept; timeout 20 umount /m; echo "SAID unmounted: \$?"
I
  cat > "$w/after.sh" <<I
[ $fs = ext4 ] && { e2fsck -p /dev/vdb; echo "SAID e2fsck -p: \$?"; }
mount -t $fs -o noatime,discard /dev/vdb /m && echo "SAID mounts: ok"; cksum /m/a/kept; ls /m/a | grep -c .; umount /m
[ $fs = xfs ] && { xfs_repair -n /dev/vdb >/tmp/o 2>&1; echo "SAID the checker: \$?"; } || { e2fsck -fn /dev/vdb >/tmp/o 2>&1; echo "SAID the checker: \$?"; }
I
  echo "== $fs, ${case#* } files: the host is full below it"; h=$w/host; mkdir -p "$h"; mount -t tmpfs -o size=250m h "$h"; truncate -s 4G "$h/x.img"
  guest below "$h/x.img" | grep -v "^$"
  echo "-- the host has room again, and the VM starts anew"; mount -o remount,size=900m "$h"; guest after "$h/x.img" | grep -v "^$"; umount "$h"
done
rm -rf "$w"
