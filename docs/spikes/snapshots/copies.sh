#!/bin/bash
# What a copy of a machine costs: copies.sh SIZE [FS...], with SIZE 1, 5 or 20.
# TREE is the system the machine is made of, MORE a folder that makes it 5 GB, and
# the 20 are 15 files of 1 GiB more, of random bytes. COPY is as in trees.sh.
# Each method in turn, ROUNDS times, with nothing cached.
. "$(dirname "$0")/common.sh"
: "${TREE:?}" "${MORE:?}" "${COPY:?}"
size=$1; shift; systems=("$@")
[ $# -gt 0 ] || systems=(ext4 xfs btrfs)
declare -A img_of dev_of
use() { fs=$1 mnt=/mnt/spike-$1 img=${img_of[$1]} dev=${dev_of[$1]}; }
for fs in "${systems[@]}"; do
  disk "$fs" "${DISK:-45G}"; img_of[$fs]=$img; dev_of[$fs]=$dev
  if [ "$fs" = btrfs ]; then btrfs -q subvolume create "$mnt/m"; else mkdir "$mnt/m"; fi
  cp -a "$TREE/." "$mnt/m/"
  [ "$size" = 1 ] || cp -a "$MORE" "$mnt/m/more"
  [ "$size" != 20 ] || for i in $(seq 15); do head -c 1G /dev/urandom > "$mnt/m/big$i"; done
  echo "$fs: $(find "$mnt/m" | wc -l) files and folders, $(du -sm "$mnt/m" | cut -f1) MiB"
done
one() { # METHOD COMMAND…
  local before time gone
  cold; before=$(used); time=$(timed "${@:2}")
  local more=$(($(used) - before))
  cold; gone=$(timed remove)
  printf '%-6s %-28s %8.2f s %6d MiB more, deleted in %.2f s\n' "$fs" "$1" "$time" "$more" "$gone"
}
remove() { if [ "$fs" = btrfs ] && [ "$(stat -c %i "$mnt/c")" = 256 ]; then btrfs -q subvolume delete "$mnt/c"; else rm -rf "$mnt/c"; fi; }
for _ in $(seq "${ROUNDS:-3}"); do
  for fs in "${systems[@]}"; do
    use "$fs"
    if [ "$fs" = ext4 ] || [ "$size" = 1 ]; then one "plain copy" cp -a --reflink=never "$mnt/m" "$mnt/c"; fi
    [ "$fs" = ext4 ] || one "the agent's copy, cloning" "$COPY" "$mnt/m" "$mnt/c"
    [ "$fs" != btrfs ] || one "snapshot of a subvolume" btrfs -q subvolume snapshot "$mnt/m" "$mnt/c"
  done
done
for fs in "${systems[@]}"; do use "$fs"; undisk; done
