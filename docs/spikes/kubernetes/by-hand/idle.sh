#!/bin/bash
# idle.sh NAME RUN_SCRIPT KUBECONFIG [ENV…] -- EXTRA_ARGS: idle cost after 25 s of settling, over 45 s
name=$1 run=$2 kc=$3; shift 3; envs=(); while [ "$1" != -- ]; do envs+=("$1"); shift; done; shift
pkill -f "bin/k3s server"; while pgrep -f "bin/k3s server" >/dev/null; do sleep .2; done
env "${envs[@]}" nohup $run "$@" > $S/logs/k3s-idle.log 2>&1 &
sleep 28; P=$(pgrep -f "bin/k3s server"|head -1); D=$(cat /run/hc-docker.pid); C=$(pgrep -f 'containerd --config /run/hc-docker')
E2=$(pgrep -P $P -x containerd)
t(){ awk '{print $14+$15}' /proc/$1/stat 2>/dev/null || echo 0; }; a=$(t $P) b=$(t $D) c=$(t $C) e=$(t $E2); io=$(awk '/^write_bytes/{print $2}' /proc/$P/io)
sleep 45
pct(){ echo "scale=1; $1/45" | bc; }
echo "$name: k3s $(pct $(( $(t $P)-a )))% dockerd $(pct $(( $(t $D)-b )))% containerd $(pct $(( $(t $C)-c )))% own-containerd $(pct $(( $(t $E2)-e )))% | anon $(awk '/RssAnon/{print int($2/1024)}' /proc/$P/status) MB rss $(awk '/VmRSS/{print int($2/1024)}' /proc/$P/status) MB written $(( ($(awk '/^write_bytes/{print $2}' /proc/$P/io)-io)/1024 )) kB"
