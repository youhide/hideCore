#!/bin/bash
# What a database costs on each file system, and after a snapshot of it: pgbench's
# transactions a second (8 clients, 10 s), in turns. Each commit waits for the disk.
. "$(dirname "$0")/common.sh"
PG=${PG:-$(echo /usr/lib/postgresql/*/bin)}
as() { setpriv --reuid=postgres --regid=postgres --init-groups "$@"; }
declare -A img_of dev_of
for fs in ext4 xfs btrfs; do
  disk $fs 12G; img_of[$fs]=$img; dev_of[$fs]=$dev
  if [ $fs = btrfs ]; then btrfs -q subvolume create "$mnt/m"; else mkdir "$mnt/m"; fi
  chown postgres "$mnt/m"; cd "$mnt"
  as "$PG/initdb" -D m/pg -A trust >/dev/null
  printf "unix_socket_directories='%s/m'\nlisten_addresses=''\n" "$mnt" >> m/pg/postgresql.conf
  as "$PG/pg_ctl" -D m/pg -w -l m/log start >/dev/null
  as "$PG/pgbench" -q -i -s 20 -h "$mnt/m" postgres 2>/dev/null
  as "$PG/pg_ctl" -D m/pg -w stop >/dev/null
done
turn() {
  for fs in ext4 xfs btrfs; do
    mnt=/mnt/spike-$fs; cd "$mnt"; cold
    as "$PG/pg_ctl" -D m/pg -w -l m/log start >/dev/null
    echo "$fs, $1: $(as "$PG/pgbench" -c 8 -j 2 -T 10 -h "$mnt/m" postgres 2>/dev/null | grep '^tps' | cut -d' ' -f3) transactions a second"
    as "$PG/pg_ctl" -D m/pg -w stop >/dev/null
  done
}
for round in 1 2 3; do turn "round $round"; done
for fs in xfs btrfs; do mnt=/mnt/spike-$fs; cd "$mnt"
  if [ $fs = btrfs ]; then btrfs -q subvolume snapshot m s; else cp -a --reflink=always m s; fi; done
for round in 1 2 3; do turn "after a snapshot, round $round"; done
cd /; for fs in ext4 xfs btrfs; do mnt=/mnt/spike-$fs img=${img_of[$fs]} dev=${dev_of[$fs]}; undisk; done
