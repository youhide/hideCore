#!/bin/bash
# What a machine's folder can do on each file system: yes or no. COPY is a program
# that copies FROM to TO with the agent's `copy::tree`.
. "$(dirname "$0")/common.sh"
: "${COPY:?a program that calls copy::tree}"
yes_no() { if "${@:2}" >/dev/null 2>"$WORK/said"; then echo "$1: yes"; else echo "$1: no ($(tail -1 "$WORK/said"))"; fi; }
for fs in ext4 xfs btrfs; do
  disk $fs 3G
  echo "== $fs, new: $(onhost) MiB on the host"
  cd "$mnt"; mkdir m mapped low up work all; echo one > m/file
  yes_no "a mount with other owners" mount --bind -o X-mount.idmap=b:0:1048576:65536 m mapped
  # As the machine's root, who is 1048576 outside: what Docker in it does.
  yes_no "overlayfs in that mount, by its root" "$here/as-machine.py" sh -ec '
      d=mapped/d; mkdir -p $d/low $d/up $d/work $d/all; echo 1 > $d/low/f
      mount -t overlay o -o lowerdir=$d/low,upperdir=$d/up,workdir=$d/work $d/all
      echo 2 > $d/all/f; test "$(cat $d/up/f)" = 2'
  umount mapped
  yes_no "cp --reflink=always" cp --reflink=always m/file m/clone
  # 100 MiB of data in a file of 1 GiB, and 100 MiB without holes.
  truncate -s 1G m/holes; dd if=/dev/urandom of=m/holes bs=1M count=100 seek=300 conv=notrunc status=none
  dd if=/dev/urandom of=m/full bs=1M count=100 status=none
  before=$(used); "$COPY" m copy; after=$(used)
  echo "the agent's copy of 200 MiB with 924 MiB of holes: $((after - before)) MiB more; the copy of the file with holes takes $(($(stat -c %b copy/holes) / 2048)) MiB"
  cmp m/holes copy/holes && cmp m/full copy/full && echo "its content is the same"
  before=$(onhost); rm copy/full copy/holes; sync -f "$mnt"; sleep 1; echo "host after the copy is deleted: $before to $(onhost) MiB"
  rm m/full m/holes; for look in $(seq 40); do now=$(onhost); [ "$now" -lt 100 ] && break; sleep 1; done
  echo "and the original too: $now MiB, at look $look, one a second"
  cd /; undisk
done

disk btrfs 3G; cd "$mnt"
echo "== btrfs, snapshots of subvolumes"
btrfs -q subvolume create m; mkdir -p m/var; echo one > m/var/file
btrfs -q subvolume create m/var/inner; echo two > m/var/inner/file
btrfs -q subvolume snapshot m s
echo "a subvolume in the machine, in its snapshot: $(find s/var/inner -type f | wc -l) files of 1"
mkdir -p r/etc r/usr/lib/tmpfiles.d; rm -rf r; btrfs -q subvolume create r; mkdir -p r/etc
echo root:x:0:0::/: > r/etc/passwd; echo root:x:0: > r/etc/group
echo 'v /srv 0755 root root' > t.conf
systemd-tmpfiles --root="$mnt/r" --create "$mnt/t.conf" || true
echo "a folder that systemd-tmpfiles makes with v in a machine that is a subvolume: inode $(stat -c %i r/srv) (256 is a subvolume)"
chmod 777 .
echo "as an ordinary user, in a user namespace:"
setpriv --reuid=65534 --regid=65534 --clear-groups unshare --user --map-root-user sh -c '
  btrfs -q subvolume create mine && echo created; echo x > mine/file
  btrfs -q subvolume snapshot mine again && echo snapshot
  btrfs -q subvolume snapshot -r mine kept && echo "read-only snapshot"
  btrfs -q subvolume delete again 2>/dev/null && echo "deleted by the ioctl" || echo "not deleted by the ioctl"
  rm -rf again && echo "deleted by rm -rf"
  rm -rf kept 2>/dev/null && echo "read-only one deleted by rm -rf" || echo "read-only one not deleted by rm -rf"
' 2>&1 | sed 's/^/  /'
cd /; undisk; rm -f "$WORK/said"
