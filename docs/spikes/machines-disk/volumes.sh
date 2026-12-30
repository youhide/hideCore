#!/bin/bash
# Whether Docker's volumes should be on a disk that clones, too: for how long the containers of a
# volume stand still for its snapshot, what a database costs after one, and what it takes to move.
# As the agent does it (ADR 0051): on ext4 the files are read first, and the pause is the copy into
# memory; on XFS what was written goes to the disk first, and the pause is the cloning.
# ../snapshots/common.sh says what it needs. TIMES is how often each is done.
. "$(dirname "$0")/../snapshots/common.sh"
PG=${PG:-$(echo /usr/lib/postgresql/*/bin)}
TIMES=${TIMES:-3} ROUNDS=${ROUNDS:-3}
as() { setpriv --reuid=postgres --regid=postgres --init-groups "$@"; }
now() { date +%s.%N; }
since() { echo "$(now) - $1" | bc | sed 's/^\./0./' | cut -c1-5; }

# database SCALE: about 15 MB for each
database() {
  mkdir "$mnt/v"; chown postgres "$mnt/v"; cd "$mnt" || exit
  as "$PG/initdb" -D v/pg -A trust > /dev/null
  printf "unix_socket_directories='%s/v'\nlisten_addresses=''\nmax_wal_size='1GB'\n" "$mnt" >> v/pg/postgresql.conf
  up; as "$PG/pgbench" -q -i -s "$1" -h "$mnt/v" postgres 2> /dev/null; down
}
up() { as "$PG/pg_ctl" -D "$mnt/v/pg" -w -l "$mnt/v/log" start > /dev/null; }
down() { as "$PG/pg_ctl" -D "$mnt/v/pg" -w stop > /dev/null; }
small() { mkdir "$mnt/v"; (cd "$mnt/v" || exit; mkdir $(seq 200); for d in $(seq 200); do split -b 4096 -a 3 <(head -c 819200 /dev/urandom) "$d/f"; done); }

snapshots() {
  local size files begin first still
  size=$(du -sm "$mnt/v" | cut -f1) files=$(find "$mnt/v" -type f | wc -l)
  for _ in $(seq "$TIMES"); do
    cold; begin=$(now)
    if [ "$fs" = xfs ]; then sync -f "$mnt"; else find "$mnt/v" -type f -exec cat {} + > /dev/null; fi
    first=$(since "$begin"); begin=$(now)
    cp -a --reflink=auto "$mnt/v" "$mnt/s"
    still=$(since "$begin"); begin=$(now); sync -f "$mnt"
    echo "$fs, $1, $size MB in $files files: $first s before, stands still $still s, $(since "$begin") s after"
    rm -rf "$mnt/s"; sync -f "$mnt"
  done
}

rate() { up; as "$PG/pgbench" -c 8 -j 2 -T 10 -h "$mnt/v" postgres 2> /dev/null | grep '^tps' | cut -d' ' -f3 | cut -d. -f1; down; }

for fs in ext4 xfs; do
  disk $fs 14G; small; snapshots "small files"; cd /; undisk
  disk $fs 14G; database 90; snapshots "a database"
  for round in $(seq "$ROUNDS"); do cold; echo "$fs, before, round $round: $(rate) transactions a second"; done
  cp -a --reflink=auto "$mnt/v" "$mnt/s"; sync -f "$mnt"
  for round in $(seq "$((ROUNDS + 2))"); do cold; echo "$fs, after a snapshot, round $round: $(rate) transactions a second"; done
  cd /; undisk
done
fs=ext4; disk ext4 14G; database 220; snapshots "a larger one"; cd /
from=$mnt from_img=$img from_dev=$dev; disk xfs 14G
for _ in $(seq "$TIMES"); do
  rm -rf "$mnt/v"; sync -f "$mnt"; cold; begin=$(now)
  cp -a "$from/v" "$mnt/v"; sync -f "$mnt"
  echo "moved from ext4 to xfs, $(du -sm "$from/v" | cut -f1) MB: $(since "$begin") s"
done
snapshots "a larger one"; undisk
mnt=$from img=$from_img dev=$from_dev; undisk
