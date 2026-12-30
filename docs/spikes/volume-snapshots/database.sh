#!/bin/bash
# What a copy of a volume holds of a PostgreSQL that is writing to it: database.sh [TIMES].
# Its container is paused with `docker pause`, the volume's folder is copied, and it goes on.
# Each copy is started in a container of its own, which replays the journal; then every sum and
# every index is checked, and that nothing is missing of what a client had been told was
# committed. Runs as root beside a Docker whose volumes it can read. Everything it makes is
# called spike-*, and goes at the end.
set -euo pipefail
image=${IMAGE:-postgres:18-alpine} times=${1:-5}
work=$(mktemp -d); clients=()
clean() {
  [ ${#clients[@]} = 0 ] || kill "${clients[@]}" 2>/dev/null || true
  docker ps -aq --filter name=^spike- | xargs -r docker rm -f >/dev/null
  docker volume ls -q --filter name=^spike- | xargs -r docker volume rm >/dev/null
  rm -r "$work"
}
trap clean EXIT
data() { docker volume inspect -f '{{.Mountpoint}}' "$1"; }
sql() { docker exec -i "$1" psql -U postgres -XAtq -c "$2" 2>&1; }
ready() { for _ in $(seq 300); do
    docker exec "$1" pg_isready -q -h 127.0.0.1 2>/dev/null && return
    [ "$(docker inspect -f '{{.State.Running}}' "$1")" = true ] || return 1; sleep 0.1; done; return 1; }
start() { docker run -d --name "$@" -e POSTGRES_HOST_AUTH_METHOD=trust -e PGDATABASE=postgres "$image" >/dev/null; }
copy() { cp -a --reflink=auto "$1/." "$2/"; }
now() { date +%s%3N; }

docker volume create spike-data >/dev/null
start spike-db -v spike-data:/var/lib/postgresql; ready spike-db
docker exec spike-db pgbench -U postgres -q -i -s "${SCALE:-20}" 2>/dev/null
sql spike-db "create table told (n int primary key); create unlogged table quick as select 1 as n; create extension amcheck"
docker exec spike-db pgbench -U postgres -c 8 -j 2 -T 3600 >"$work/bench" 2>&1 & clients+=($!)
# Counts, and writes down each number once the database has said that it is committed.
seq 1 100000000 | sed 's/.*/insert into told values (&) returning n;/' |
  docker exec -i spike-db psql -U postgres -XAtq >"$work/told" 2>&1 & clients+=($!)
sleep 5

right="select (select sum(abalance) from pgbench_accounts)=(select sum(bbalance) from pgbench_branches)
  and (select sum(delta) from pgbench_history)=(select sum(tbalance) from pgbench_tellers)
  and (select sum(delta) from pgbench_history)=(select sum(abalance) from pgbench_accounts)"
index="select count(bt_index_check(c.oid, true)) > 0 from pg_index i join pg_class c on c.oid=i.indexrelid
  join pg_am a on a.oid=c.relam where a.amname='btree' and c.relpersistence='p'"
good=0 held=
for round in $(seq "$times"); do
  docker volume create spike-copy >/dev/null
  sync -f "$(data spike-data)"; began=$(now)
  docker pause spike-db >/dev/null; told=$(tail -n 1 "$work/told")
  copy "$(data spike-data)" "$(data spike-copy)"
  docker unpause spike-db >/dev/null; held="$held $(($(now) - began))"
  start spike-second -v spike-copy:/var/lib/postgresql
  if ready spike-second; then
    has=$(sql spike-second "select max(n) from told")
    all="$(sql spike-second "$right") $(sql spike-second "$index") $([ "$has" -ge "$told" ] && echo t)"
  else all="does not start"; fi
  if [ "$all" = "t t t" ]; then good=$((good + 1)); else echo "round $round: $all"; fi
  [ "$round" -lt "$times" ] || echo "an unlogged table of 1 row has $(sql spike-second 'select count(*) from quick') in the copy"
  docker rm -f spike-second >/dev/null; docker volume rm spike-copy >/dev/null
done
echo "paused and copied: right, and with all that was committed, in $good of $times"
echo "stood still for$held ms, with $(du -sm "$(data spike-data)" | cut -f1) MB"
echo "the clients had $(grep -c -i 'error\|fatal\|aborted' "$work/bench" || true) errors"

# What a container that is only paused has once its volume's folder is exchanged for another.
docker volume create spike-copy >/dev/null; docker pause spike-db >/dev/null
copy "$(data spike-data)" "$(data spike-copy)"
touch "$(data spike-copy)/other"
one=$(data spike-data) two=$(data spike-copy)
mv "$one" "$one-old"; mv "$two" "$one"
docker unpause spike-db >/dev/null
echo "a paused container after an exchange sees the $(docker exec spike-db ls /var/lib/postgresql | grep -q other && echo new || echo old) files"
kill "${clients[@]}" 2>/dev/null || true; clients=()
docker rm -f spike-db >/dev/null

# A database with its journal in a second volume, and only the first goes back.
docker volume create spike-first >/dev/null; docker volume create spike-journal >/dev/null
start spike-two -v spike-first:/var/lib/postgresql -v spike-journal:/journal -e POSTGRES_INITDB_WALDIR=/journal/wal
ready spike-two; docker exec spike-two pgbench -U postgres -q -i -s 5 2>/dev/null
docker exec spike-two pgbench -U postgres -c 4 -T 5 >/dev/null 2>&1
docker pause spike-two >/dev/null; mkdir "$work/kept"; copy "$(data spike-first)" "$work/kept"
docker unpause spike-two >/dev/null
docker exec spike-two pgbench -U postgres -c 4 -T 20 >/dev/null 2>&1; sql spike-two checkpoint >/dev/null
sql spike-two "select pg_switch_wal()" >/dev/null; sql spike-two checkpoint >/dev/null
docker stop spike-two >/dev/null
first=$(data spike-first); mv "$first" "$first-old"; mkdir "$first"; copy "$work/kept" "$first"
docker start spike-two >/dev/null
if ready spike-two; then echo "without its journal it starts, and its sums are right: $(sql spike-two "$right")"
else echo "without its journal it does not start: $(docker logs spike-two 2>&1 | grep -E 'PANIC|FATAL' | tail -n 1)"; fi
