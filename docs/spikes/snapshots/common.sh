# What the scripts here share. They need root, loop devices, and WORK, a folder on a
# disk with room; everything they make is in there or mounted at /mnt/spike-FS, and goes
# at the end.
# shellcheck shell=bash
set -euo pipefail
# One at a time: they share the mount points, and would time each other.
exec 9> "${WORK:?a folder with room for the disks}/lock"; flock -n 9 || { echo "another one runs" >&2; exit 1; }
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)

# A sparse file as a disk, formatted and mounted as the agent would: disk FS SIZE.
# Sets $mnt, $img and $dev.
disk() {
  fs=$1
  img=$WORK/$fs.img mnt=/mnt/spike-$fs
  mkdir -p "$mnt"
  rm -f "$img"
  truncate -s "$2" "$img"
  case $fs in
    ext4) mkfs.ext4 -q -J size=128 -E nodiscard,assume_storage_prezeroed=1 "$img" ;;
    xfs) mkfs.xfs -q -K "$img" ;;
    btrfs) mkfs.btrfs -q -K "$img" >/dev/null ;;
  esac
  dev=$(losetup --find --show --direct-io=on "$img")
  attach
}

attach() {
  case $fs in
    btrfs) mount -o noatime,discard=async "$dev" "$mnt" ;;
    *) mount -o noatime,discard "$dev" "$mnt" ;;
  esac
}

undisk() {
  umount "$mnt"
  losetup -d "$dev"
  rm -f "$img"
  rmdir "$mnt"
}

# MiB the file system says are used, and MiB the disk's file takes on the host.
used() { sync -f "$mnt"; df --output=used -B1M "$mnt" | tail -1 | tr -d ' '; }
onhost() { sync -f "$mnt"; echo $(($(stat -c %b "$img") / 2048)); }

cold() { sync; echo 3 > /proc/sys/vm/drop_caches; }

# Seconds that a command takes, until what it wrote is on the disk.
timed() {
  local begin end
  begin=$(date +%s.%N)
  "$@" >/dev/null
  sync -f "$mnt"
  end=$(date +%s.%N)
  echo "$end - $begin" | bc | sed 's/^\./0./'
}
