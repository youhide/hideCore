#!/bin/bash
# What a hint costs besides a database: a large file that is written anew in order, after a snapshot,
# and in small steps in any order; the next snapshot of a file in many pieces.
# HINT: in blocks of 4 KiB, as mkfs.xfs takes it, or nothing.
. "$(dirname "$0")/../snapshots/common.sh"
FEATURES="-m crc=1,finobt=1,inobtcount=1,rmapbt=1,reflink=1,bigtime=1 -i sparse=1,nrext64=1"
now() { date +%s.%N; }
since() { sync -f "$mnt"; echo "$(now) - $1" | bc | sed 's/^\./0./' | cut -c1-5; }
pieces() { xfs_bmap -v "$1" | grep -c '^ *[0-9]*: \['; }
fs=xfs img=$WORK/xfs.img mnt=/mnt/spike-xfs; mkdir -p "$mnt"; rm -f "$img"; truncate -s 9G "$img"
trap 'cd /; umount /mnt/spike-xfs 2>/dev/null; losetup -d "$dev" 2>/dev/null; rm -f "$img"' EXIT
mkfs.xfs -q -K $FEATURES ${HINT:+-d cowextsize=$HINT} "$img"; dev=$(losetup --find --show --direct-io=on "$img"); attach
echo "== cowextsize ${HINT:-left alone}"
mkdir "$mnt/v"; head -c 1G /dev/urandom > "$mnt/new"; dd if="$mnt/new" of="$mnt/v/f" bs=1M status=none; sync -f "$mnt"
for n in 1 2 3; do
  cp -a --reflink=always "$mnt/v" "$mnt/s"; cat "$mnt/new" > /dev/null; a=$(now)
  dd if="$mnt/new" of="$mnt/v/f" bs=1M conv=notrunc status=none; echo "1 GB written anew in order after a snapshot, $n: $(since "$a") s, $(pieces "$mnt/v/f") pieces"; rm -r "$mnt/s"; sync -f "$mnt"
done
cp -a --reflink=always "$mnt/v" "$mnt/s"
a=$(now); python3 - "$mnt/v/f" <<'P'
import os, random, sys
random.seed(5); f = os.open(sys.argv[1], os.O_WRONLY); page = os.urandom(8192)
for n in range(200000):
    os.pwrite(f, page, random.randrange(131072) * 8192)
    if n % 20000 == 19999: os.fdatasync(f)
P
echo "200,000 random pages of 8 KB: $(since "$a") s, $(pieces "$mnt/v/f") pieces, $(used) MiB used"
for n in 1 2 3; do cold; a=$(now); cp -a --reflink=always "$mnt/v" "$mnt/t"; b=$(now); s=$(since "$b"); rm -r "$mnt/t"; sleep ${WAIT:-10}; echo "the next snapshot of it, $n: stands still $(echo "$b - $a" | bc | sed 's/^\./0./' | cut -c1-5) s, $s s after"; done
cold; a=$(now); cat "$mnt/v/f" > /dev/null; echo "read in order: $(since "$a") s"
