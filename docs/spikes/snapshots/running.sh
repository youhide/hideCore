#!/bin/bash
# What a copy holds of a database that is writing: running.sh FS [TIMES]. PostgreSQL
# runs pgbench in a cgroup; its folder is copied as it runs, with the cgroup frozen,
# and as a snapshot (Btrfs). Each copy is started, which replays its journal, and
# every table and index is checked, and that no transaction is there by half. Beside it
# a program counts in two files, one after the other: no moment has them more than one
# apart, so a copy that does was not made at one moment.
. "$(dirname "$0")/common.sh"
PG=${PG:-$(echo /usr/lib/postgresql/*/bin)}
cg=$(findmnt -nt cgroup2 -o TARGET | head -1)/spike
disk "$1" 24G; cd "$mnt"
as() { setpriv --reuid=postgres --regid=postgres --init-groups "$@"; }
mkdir sock; if [ "$fs" = btrfs ]; then btrfs -q subvolume create m; else mkdir m; fi
chown postgres m sock
as "$PG/initdb" -D m/pg -A trust --data-checksums >/dev/null
echo "unix_socket_directories='$mnt/sock'
listen_addresses=''
checkpoint_timeout=30s
max_wal_size=256MB" >> m/pg/postgresql.conf
mkdir -p $cg
sh -c "echo \$\$ > $cg/cgroup.procs; exec setpriv --reuid=postgres --regid=postgres --init-groups $PG/postgres -D m/pg" >pg.log 2>&1 & 
until as "$PG/pg_isready" -q -h "$mnt/sock"; do sleep 0.2; done
as "$PG/pgbench" -q -i -s 40 -h "$mnt/sock" postgres 2>/dev/null
as "$PG/pgbench" -c 8 -j 2 -T 3600 -h "$mnt/sock" postgres >/dev/null 2>&1 & bench=$!
mkdir m/one m/two; echo 0 | tee m/one/n > m/two/n
python3 - $cg <<'P' &
import os, sys
open(sys.argv[1] + "/cgroup.procs", "w").write(str(os.getpid()))
one, two = (os.open(f"m/{name}/n", os.O_WRONLY) for name in ("one", "two"))
n = 0
while True:
    n += 1
    for file in (one, two): os.pwrite(file, b"%012d" % n, 0)
P
sleep 3
# What is not on the disk yet goes there before, not while it is held.
frozen() { sync -f "$mnt"; echo 1 > $cg/cgroup.freeze; until grep -q 'frozen 1' $cg/cgroup.events; do :; done
  local b; b=$(date +%s.%N); cp -a --reflink=auto m c; held="$held $(echo "($(date +%s.%N) - $b)*1000/1" | bc)"; echo 0 > $cg/cgroup.freeze; }
check() {
  rm -f c/pg/postmaster.pid
  as "$PG/pg_ctl" -D c/pg -o "-p 5555" -w -t 60 -l "$mnt/sock/copy.log" start >/dev/null 2>&1 || { why="does not start"; return 1; }
  local all; all=$(as psql -h "$mnt/sock" -p 5555 -XAtc "select (select sum(abalance) from pgbench_accounts)=(select sum(bbalance) from pgbench_branches) and (select sum(delta) from pgbench_history)=(select sum(tbalance) from pgbench_tellers) and (select sum(delta) from pgbench_history)=(select sum(abalance) from pgbench_accounts)" postgres 2>&1) || true
  local ok=0; why=
  [ "$all" = t ] || { why="sums differ: ${all:0:90}"; ok=1; }
  as "$PG/pg_amcheck" -h "$mnt/sock" -p 5555 --install-missing --heapallindexed postgres >amcheck 2>&1 || { why="$why; pg_amcheck: $(head -1 amcheck)"; ok=1; }
  as "$PG/pg_ctl" -D c/pg -m immediate -w stop >/dev/null 2>&1; return $ok
}
methods=("as it runs" frozen); [ "$fs" != btrfs ] || methods+=("snapshot, as it runs")
declare -A good one; held=
for round in $(seq "${2:-5}"); do for how in "${methods[@]}"; do
  case $how in
    "as it runs") cp -a --reflink=auto m c 2>/dev/null || true ;;
    frozen) frozen ;;
    *) btrfs -q subvolume snapshot m c ;;
  esac
  apart=$((10#$(cat c/one/n) - 10#$(cat c/two/n)))
  if [ $apart = 0 ] || [ $apart = 1 ]; then one[$how]=$((${one[$how]:-0} + 1)); fi
  if check; then good[$how]=$((${good[$how]:-0} + 1)); else echo "$fs, round $round, $how: $why"; fi
  if [ "$(stat -c %i c)" = 256 ]; then btrfs -q subvolume delete c; else rm -rf c; fi
done; done
for how in "${methods[@]}"; do echo "$fs, $how: the database is right in ${good[$how]:-0} of ${2:-5}, of one moment ${one[$how]:-0} of ${2:-5}"; done
echo "$fs, held frozen for$held ms, with $(du -sm m | cut -f1) MiB in $(find m | wc -l) files"
kill $bench; echo 1 > $cg/cgroup.kill; wait 2>/dev/null || true; sleep 0.5; rmdir $cg; cd /; undisk
