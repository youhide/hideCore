#!/bin/bash
# What a snapshot does to a database on XFS, whether another cowextsize hint helps, and what mending does.
# HINT: 0 for the kernel's own 128 KiB, or a size such as 4k, on the folder before there is a file.
# MEND: copy (its large files, with the database off), vacuum, tool (mend.c, built, in TOOL) or none.
# TX transactions make a round, which ends when all of it is written to its place (CHECKPOINT):
# so in each as many pages change. What else may write to them, autovacuum, is off.
. "$(dirname "$0")/../snapshots/common.sh"
PG=${PG:-$(echo /usr/lib/postgresql/*/bin)} SCALE=${SCALE:-130} TX=${TX:-40000}
FEATURES="-m crc=1,finobt=1,inobtcount=1,rmapbt=1,reflink=1,bigtime=1 -i sparse=1,nrext64=1"
xfs() { fs=xfs img=$WORK/xfs.img mnt=/mnt/spike-xfs; mkdir -p "$mnt"; rm -f "$img"; truncate -s "$1" "$img"
  mkfs.xfs -q -K $FEATURES "$img"; dev=$(losetup --find --show --direct-io=on "$img"); attach; }
as() { setpriv --reuid=postgres --regid=postgres --init-groups "$@"; }
now() { date +%s.%N; }
up() { ( as "$PG/pg_ctl" -D "$mnt/v/pg" -w -l "$mnt/v/log" start > /dev/null ) 9>&-; }
down() { as "$PG/pg_ctl" -D "$mnt/v/pg" -w stop > /dev/null; }
sql() { as "$PG/psql" -h "$mnt/v" -Atqc "$1" postgres; }
tables() { sql "select pg_relation_filepath(oid) from pg_class where relname in ('pgbench_accounts','pgbench_accounts_pkey')" | while read -r f; do ls "$mnt/v/pg/$f" "$mnt/v/pg/$f".[0-9]* 2>/dev/null; done; }
pieces() { tables | xargs xfs_bmap -v 2>/dev/null | grep -c '^ *[0-9]*: \['; }
round() { # one line: transactions a second, the same with the checkpoint, pieces, MiB used
  cold; local a b t w; a=$(now) w=$(sent)
  t=$(as "$PG/pgbench" -n -c 8 -j 2 -t $((TX / 8)) -h "$mnt/v" postgres 2>/dev/null | grep '^tps' | cut -d' ' -f3 | cut -d. -f1)
  sql checkpoint; b=$(now)
  echo "$1: $t a second, $(echo "$TX / ($b - $a)" | bc) with the checkpoint, $(pieces) pieces, $(used) MiB used, sent $(($(sent | cut -d' ' -f1) - ${w% *})) writes of $((($(sent | cut -d' ' -f2) - ${w#* }) / 2048)) MiB"; }
sent() { awk '{print $5, $7}' "/sys/block/${dev#/dev/}/stat"; } # writes, and sectors, that reached the disk
scan() { sync -f "$mnt"; down; up; cold; local a; a=$(now); sql "set max_parallel_workers_per_gather=0; select count(abalance) from pgbench_accounts" > /dev/null; echo "$1: all of the table read in $(echo "$(now) - $a" | bc | cut -c1-5) s"; }
trap 'down 2>/dev/null || true; cd /; umount /mnt/spike-xfs 2>/dev/null; losetup -d "$dev" 2>/dev/null; rm -f "$img"' EXIT

xfs "${SIZE:-9G}"; mkdir "$mnt/v"; chown postgres "$mnt/v"
[ "${HINT:-0}" = 0 ] || xfs_io -c "cowextsize $HINT" "$mnt/v"
as "$PG/initdb" -k -D "$mnt/v/pg" -A trust > /dev/null
printf "unix_socket_directories='%s/v'\nlisten_addresses=''\nmax_wal_size='1GB'\nautovacuum=off\n" "$mnt" >> "$mnt/v/pg/postgresql.conf"
up; as "$PG/pgbench" -q -i -s "$SCALE" -h "$mnt/v" postgres 2> /dev/null; sql checkpoint
echo "== hint ${HINT:-0}: $(tables | wc -l) files of $(sql "select pg_size_pretty(pg_database_size('postgres'))"), the first says $(xfs_io -c cowextsize "$(tables | head -1)")"
scan before; for n in 1 2 3; do round "before $n"; done
cp -a --reflink=always "$mnt/v/pg" "$mnt/s"; echo "a snapshot: $(used) MiB used"
for n in $(seq "${AFTER:-5}"); do round "after a snapshot $n"; done; scan "after a snapshot"
next() { local a b; for n in 1 2; do cold; a=$(now); cp -a --reflink=always "$mnt/v/pg" "$mnt/t"; b=$(now); echo "$1, the next snapshot $n: stands still $(echo "$b - $a" | bc | sed 's/^\./0./' | cut -c1-5) s"; rm -r "$mnt/t"; sleep 10; done; }
next "with one snapshot"
xfs_spaceman -c 'prealloc -s' "$mnt" 2>/dev/null || true; echo "without what was only set aside: $(used) MiB used"
rm -rf "$mnt/s"; echo "deleted: $(used) MiB used"
for n in 1 2 3; do round "after it was deleted $n"; done; scan "after it was deleted"
next "after it was deleted"
again() { for n in 1 2 3; do round "$1 $n"; done; scan "$1"; }
case ${MEND:-copy} in
  none) ;;
  tool) # with the database up: a file that it writes to meanwhile is tried again
    a=$(now); for n in 1 2 3; do "${TOOL:?mend.c, built}" $(tables) && break; done; sync -f "$mnt"; echo "mended in $(echo "$(now) - $a" | bc | cut -c1-5) s: $(pieces) pieces, $(used) MiB used"; again "after mending" ;;
  vacuum) a=$(now); sql "vacuum full pgbench_accounts"; sql checkpoint; echo "vacuum full took $(echo "$(now) - $a" | bc | cut -c1-5) s: $(pieces) pieces, $(used) MiB used"; again "after vacuum full" ;;
  copy) down; ( cd "$mnt/v/pg" || exit; find base -type f -size +8M | while read -r f; do cp -a --reflink=never "$f" "$mnt/v/new"; mv "$mnt/v/new" "$f"; done ); up; again "copied anew" ;;
esac
down; echo "bad pages: $(as "$PG/pg_checksums" -c -D "$mnt/v/pg" | sed -n 's/Bad checksums: *//p')"
umount "$mnt"; xfs_repair -n "$dev" > /dev/null 2>&1 && echo "the checker finds nothing" || echo "THE CHECKER FINDS ERRORS"; mount -o noatime "$dev" "$mnt"
