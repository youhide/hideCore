#!/bin/bash
# Mending on a disk that has no room for a second copy of the file, and while somebody writes to it.
. "$(dirname "$0")/../snapshots/common.sh"
: "${TOOL:?mend.c, built}"
fs=xfs img=$WORK/xfs.img mnt=/mnt/spike-xfs; mkdir -p "$mnt"; rm -f "$img"; truncate -s 3G "$img"
trap 'cd /; umount /mnt/spike-xfs 2>/dev/null; losetup -d "$dev" 2>/dev/null; rm -f "$img"' EXIT
mkfs.xfs -q -K -m crc=1,finobt=1,inobtcount=1,rmapbt=1,reflink=1,bigtime=1 -i sparse=1,nrext64=1 "$img"; dev=$(losetup --find --show --direct-io=on "$img"); attach
torn() { python3 - "$mnt/f" "$1" <<'P'
import os, random, sys, time
f = os.open(sys.argv[1], os.O_WRONLY); end = time.time() + float(sys.argv[2]); n = 0
while (n := n + 1) and (time.time() < end if float(sys.argv[2]) else n < 60000):
    os.pwrite(f, os.urandom(4096), random.randrange(200000) * 4096)
    if float(sys.argv[2]): time.sleep(0.01)
os.fsync(f)
P
}
head -c 800M /dev/urandom > "$mnt/f"; cp --reflink=always "$mnt/f" "$mnt/s"; torn 0
echo "== shared with a snapshot"; "$TOOL" "$mnt/f" || true
rm "$mnt/s"; sync -f "$mnt"; sleep 5
echo "== no room for a copy"; free=$(df --output=avail -B1M "$mnt" | tail -1); fallocate -l $((free - 300))M "$mnt/fill"; df -m "$mnt" | tail -1; sum=$(sha256sum < "$mnt/f"); "$TOOL" "$mnt/f" || true; df -m "$mnt" | tail -1; [ "$sum" = "$(sha256sum < "$mnt/f")" ] && echo "the file is as it was"
rm "$mnt/fill"; sync -f "$mnt"; sleep 5; df -m "$mnt" | tail -1
echo "== somebody writes a page every 10 ms"; torn 12 & sleep 1; "$TOOL" "$mnt/f" || true; wait
echo "== nobody does"; sum=$(sha256sum < "$mnt/f"); "$TOOL" "$mnt/f"; [ "$sum" = "$(sha256sum < "$mnt/f")" ] && echo "the file is as it was"
umount "$mnt"; xfs_repair -n "$dev" >/dev/null 2>&1 && echo "the checker finds nothing"; attach
