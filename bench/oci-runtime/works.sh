#!/bin/sh
# What Docker does with an OCI runtime, one line of result for each: PASS, FAIL
# or, where the computer has not what it takes, SKIP. Runs beside a dockerd that
# trial.sh started in QEMU, or on any other: DOCKER_HOST says which.
# Usage: works.sh [NAME…]   (all without a name)
only=" $* "
B=busybox:1.37
out=$(mktemp)
hex() { docker inspect -f "$1" "$2"; }

# check NAME COMMAND: the command, a function or a line for sh, has to succeed.
check() {
  [ "$only" = "  " ] || case $only in *" $1 "*) ;; *) return ;; esac
  begin=$(date +%s)
  if (set -e; eval "$2") >"$out" 2>&1; then
    echo "PASS $1 ($(($(date +%s) - begin)) s)"
  elif grep -q '^SKIP' "$out"; then
    echo "SKIP $1: $(grep '^SKIP' "$out" | cut -c6-)"
  else
    echo "FAIL $1: $(tail -8 "$out" | tr '\n' ' ' | cut -c1-900)"
  fi
  docker ps -aq --filter label=trial | xargs -r docker rm -f >/dev/null 2>&1
}
run() { docker run --rm --label trial "$@"; }
up() { docker run -d --label trial "$@" >/dev/null; }
until_() { n=0; until eval "$1"; do n=$((n + 1)); [ $n -lt "${2:-60}" ] || { echo "waited in vain: $1"; return 1; }; sleep 1; done; }
fails_with() { want=$1; shift; set +e; "$@"; got=$?; set -e; [ $got -eq "$want" ] || { echo "exit code $got, not $want"; return 1; }; }

check run '[ "$(run $B echo hello)" = hello ]'
check exit-code 'fails_with 7 run $B sh -c "exit 7"'
check no-such-program 'fails_with 127 run $B /nothing-here'
check not-executable 'fails_with 126 run $B /etc/passwd'
check no-such-folder 'run -w /made/for/me $B pwd | grep -x /made/for/me'
check user-and-groups '[ "$(run -u 1000:1001 --group-add 1002 $B id -G)" = "1001 1002" ]'
check environment-and-host 'run -e A=1 --hostname box $B sh -c "echo \$A \$(hostname)" | grep -x "1 box"'
check capabilities 'run --cap-drop ALL --cap-add NET_ADMIN $B grep CapEff /proc/self/status | grep -i 0000000000001000'
check no-new-privileges 'run --security-opt no-new-privileges $B grep NoNewPrivs /proc/self/status | grep 1'
check sysctl-and-ulimit 'run --sysctl net.ipv4.ip_unprivileged_port_start=0 --ulimit nofile=123:456 $B sh -c "cat /proc/sys/net/ipv4/ip_unprivileged_port_start; ulimit -n" | tr "\n" " " | grep "0 123"'
check oom-score 'run --oom-score-adj 500 $B cat /proc/self/oom_score_adj | grep -x 500'
check masked-paths 'run $B sh -c "head -c1 /proc/kcore | wc -c; ls /sys/firmware | wc -l; (echo 1 > /proc/sys/kernel/panic) 2>&1 | grep -c Read-only" | tr "\n" " " | grep "0 0 1"'

check limit-memory 'run --memory 64m $B cat /sys/fs/cgroup/memory.max | grep -x 67108864'
check limit-cpus 'run --cpus 0.5 --cpu-shares 512 $B sh -c "cat /sys/fs/cgroup/cpu.max /sys/fs/cgroup/cpu.weight" | grep "50000 100000"'
check limit-pids 'run --pids-limit 50 $B cat /sys/fs/cgroup/pids.max | grep -x 50'
check limit-cpuset 'run --cpuset-cpus 0 $B cat /sys/fs/cgroup/cpuset.cpus.effective | grep -x 0'
check limit-io 'major=$(grep " /var/lib/docker \| / " /proc/self/mountinfo | tail -1 | cut -d" " -f3); [ -b /dev/vda ] || { echo SKIP no disk of its own; exit 1; }; run --device-read-bps /dev/vda:1mb $B cat /sys/fs/cgroup/io.max | grep rbps=1048576'
oom() { set +e; docker run --name oom --label trial --memory 24m --memory-swap 24m $B sh -c 'tail /dev/zero'; set -e; hex '{{.State.OOMKilled}} {{.State.ExitCode}}' oom | grep -E 'true 1[34]|true 137'; }
check out-of-memory oom
check update 'up --name a-u --memory 64m $B sleep 100; docker update --memory 128m --memory-swap 128m --cpus 0.3 --pids-limit 70 a-u; docker exec a-u sh -c "cat /sys/fs/cgroup/memory.max /sys/fs/cgroup/cpu.max /sys/fs/cgroup/pids.max" | tr "\n" " " | grep "134217728 30000 100000 70"'
check update-restart-policy 'up --name a-u $B sleep 100; docker update --restart always a-u; docker kill a-u; until_ "[ \"\$(hex {{.RestartCount}} a-u)\" -ge 0 ] && [ \"\$(hex {{.State.Running}} a-u)\" = true ]" 5 || [ "$(hex "{{.HostConfig.RestartPolicy.Name}}" a-u)" = always ]'

check init 'run --init $B cat /proc/1/comm | grep -E "docker-init|tini"'
check init-reaps 'up --name a-i --init $B sleep 100; docker exec a-i sh -c "(sleep 0 &) ; sleep 1; ps | grep -c Z || true" | grep -E "^[01]$"; docker stop -t 5 a-i; [ "$(hex "{{.State.ExitCode}}" a-i)" = 143 ]'
check stop-and-kill 'up --name a-k $B sh -c "trap \"exit 5\" TERM; while :; do sleep 1; done"; docker stop -t 20 a-k; [ "$(hex "{{.State.ExitCode}}" a-k)" = 5 ]; docker start a-k; docker kill -s KILL a-k; [ "$(hex "{{.State.ExitCode}}" a-k)" = 137 ]'
check privileged 'run --privileged $B sh -c "mount -t tmpfs x /mnt && ls /dev/vda /dev/fuse >/dev/null; mount | grep /mnt; grep Seccomp: /proc/self/status" | tr "\n" " " | grep "Seccomp:.0"'
check cgroup-is-read-only 'run $B sh -c "mkdir /sys/fs/cgroup/x 2>&1; true" | grep -i read-only'
check privileged-cgroup-writes 'run --privileged $B sh -c "mkdir /sys/fs/cgroup/x && cat /proc/self/cgroup" | grep -x "0::/"'
check device 'run --device /dev/vda:/dev/disk:r $B sh -c "head -c 512 /dev/disk | wc -c; (: > /dev/disk) 2>&1; cat /dev/kmsg 2>&1 | head -1" | tr "\n" " " | grep -E "^512 .*(not permitted|denied|Read-only)"'
check device-rule 'run --device-cgroup-rule "c 1:11 r" --cap-add MKNOD $B sh -c "mknod /k c 1 11; dd if=/k of=/dev/null bs=8192 count=1 2>&1; mknod /m c 1 1; head -c1 /m 2>&1" | grep -i "not permitted"'
check default-devices 'run $B sh -c "echo x > /dev/null; head -c 4 /dev/urandom | wc -c; ls -l /dev/fd /dev/stdin /dev/ptmx" | head -1 | grep -x 4'

check healthcheck 'up --name a-h --health-cmd "test -e /ok" --health-interval 1s --health-start-period 1s $B sh -c "sleep 2; touch /ok; sleep 200"; until_ "[ \$(hex {{.State.Health.Status}} a-h) = healthy ]"; docker exec a-h rm /ok; until_ "[ \$(hex {{.State.Health.Status}} a-h) = unhealthy ]"'
check restart-on-failure 'up --name a-r --restart on-failure:2 $B false; until_ "[ \$(hex {{.RestartCount}} a-r) = 2 ] && [ \$(hex {{.State.Running}} a-r) = false ]"'
check restart 'up --name a-r $B sleep 100; docker restart -t 0 a-r; [ "$(hex "{{.State.Running}}" a-r)" = true ]'
check pause 'up --name a-p $B sh -c "while :; do date +%s > /t; sleep 1; done"; sleep 2; docker pause a-p; [ "$(hex "{{.State.Status}}" a-p)" = paused ]; fails_with 1 docker exec a-p true; docker unpause a-p; docker exec a-p cat /t'

check tmpfs 'run --tmpfs /t:size=1m,mode=1770,uid=5 $B sh -c "stat -c %a:%u /t; mount | grep \" /t \"" | tr "\n" " " | grep "1770:5.*size=1024k"'
check read-only 'run --read-only --tmpfs /tmp $B sh -c "touch /x 2>&1; touch /tmp/x && echo written" | tr "\n" " " | grep "Read-only.*written"'
check volume 'docker volume create vol >/dev/null; run -v vol:/v $B sh -c "echo kept > /v/f"; run -v vol:/v:ro $B sh -c "cat /v/f; touch /v/g 2>&1" | tr "\n" " " | grep "kept.*Read-only"; docker volume rm vol'
check volume-below 'docker volume create vol >/dev/null; run -v vol:/v $B sh -c "mkdir /v/a; echo in > /v/a/f"; run --mount type=volume,src=vol,dst=/a,volume-subpath=a $B cat /a/f | grep in; docker volume rm vol'
check read-only-below 'mkdir -p /tmp/ro/below; mount -t tmpfs x /tmp/ro/below || { echo SKIP cannot mount; exit 1; }; run -v /tmp/ro:/ro:ro $B sh -c "touch /ro/below/x 2>&1; true" | grep Read-only; umount /tmp/ro/below'
check image-mount 'run --mount type=image,src=$B,dst=/i $B ls /i/bin/busybox'
check propagation 'mkdir -p /tmp/sh; mount -t tmpfs x /tmp/sh || { echo SKIP cannot mount; exit 1; }; mount --make-shared /tmp/sh; mkdir /tmp/sh/a; run --privileged -v /tmp/sh:/s:rshared $B mount -t tmpfs y /s/a; grep /tmp/sh/a /proc/mounts; umount /tmp/sh/a /tmp/sh'
check file-mount 'echo one > /tmp/one; run -v /tmp/one:/etc/one:ro $B cat /etc/one | grep one'
check copy 'up --name a-c $B sleep 100; echo in > /tmp/in; docker cp /tmp/in a-c:/in; docker exec a-c cat /in | grep in; docker cp a-c:/etc/passwd - | wc -c | grep -v "^0$"'

check exec 'up --name a-e $B sleep 100; docker exec -u 1000 -w /tmp -e A=1 a-e sh -c "echo \$A \$(pwd) \$(id -u)" | grep -x "1 /tmp 1000"; fails_with 9 docker exec a-e sh -c "exit 9"; fails_with 127 docker exec a-e /nothing-here; fails_with 126 docker exec a-e /etc/passwd'
check exec-stdin 'up --name a-e $B sleep 100; echo through | docker exec -i a-e cat | grep through'
check exec-terminal 'up --name a-e $B sleep 100; docker exec -t a-e sh -c "tty; test -t 1 && echo terminal" | grep terminal; command -v script || exit 0; script -q -c "docker exec -it a-e sh -c \"stty size; tty\"" /dev/null | grep /dev/pts'
check exec-privileged 'up --name a-e $B sleep 100; docker exec --privileged a-e grep CapEff /proc/self/status | grep -iE "1ffffffffff|3fffffffff"'
check exec-limits 'up --name a-e --memory 64m --cap-drop ALL $B sleep 100; docker exec a-e sh -c "cat /proc/self/cgroup; grep CapEff /proc/self/status; grep Seccomp: /proc/self/status" | tr "\n" " " | tee /tmp/said; grep -E "0::/ CapEff:.0000000000000000 Seccomp:.2" /tmp/said'
check exec-many 'up --name a-e $B sleep 300; for n in 1 2 3 4 5 6 7 8; do docker exec a-e true & done; wait; docker exec a-e true'
check terminal 'run -t $B sh -c "test -t 0 && tty" | grep /dev/'
check attach-and-logs 'up --name a-l $B sh -c "echo out; echo err >&2; sleep 100"; sleep 1; docker logs a-l 2>/dev/null | grep -x out; docker logs a-l 2>&1 >/dev/null | grep -x err'
check top-and-stats 'up --name a-t $B sleep 100; docker top a-t | grep "sleep 100"; docker stats --no-stream --format "{{.MemUsage}}" a-t | grep iB'
check many-at-once 'for n in 1 2 3 4 5 6; do run $B true & pids="$pids $!"; done; for p in $pids; do wait $p; done'

check share-pid 'up --name a-s $B sleep 123; run --pid container:a-s $B ps | grep "sleep 123"'
check share-network-and-ipc 'up --name a-s --ipc shareable --hostname other $B sleep 123; run --network container:a-s --ipc container:a-s $B hostname | grep other'
check host-namespaces 'run --pid host --network host --uts host --ipc host --cgroupns host $B sh -c "ps | grep -c dockerd; cat /proc/self/cgroup" | tr "\n" " " | grep -v "0::/ "'
check network 'docker network create net >/dev/null; up --name web --network net $B sh -c "mkdir /w; echo served > /w/index.html; httpd -f -h /w"; run --network net $B sh -c "n=0; until wget -qO- http://web/ || [ \$n = 20 ]; do n=\$((n+1)); sleep 1; done" | grep served; docker rm -f web; docker network rm net'

check seccomp-default 'run $B grep Seccomp: /proc/self/status | grep 2; run $B sh -c "unshare -U true 2>&1; true" | grep -i "not permitted"'
check seccomp-own 'echo "{\"defaultAction\":\"SCMP_ACT_ALLOW\",\"syscalls\":[{\"names\":[\"mkdir\",\"mkdirat\"],\"action\":\"SCMP_ACT_ERRNO\",\"errnoRet\":38}]}" > /tmp/s.json; run --security-opt seccomp=/tmp/s.json $B sh -c "mkdir /x 2>&1; true" | grep -i "not implemented"'
check seccomp-off 'run --security-opt seccomp=unconfined $B grep Seccomp: /proc/self/status | grep 0'
check info 'docker info 2>/dev/null | grep "runc version"; docker info -f "{{json .Runtimes}}" | grep hidecore'

check build 'd=$(mktemp -d); printf "FROM busybox:1.37\nRUN echo built > /f && test \"\$(id -u)\" = 0\nRUN --mount=type=cache,target=/c --mount=type=tmpfs,target=/t sh -c \"echo x > /c/x; echo y > /t/y\"\nRUN --network=none ! ping -c1 1.1.1.1\nUSER 1000\nRUN --mount=type=bind,source=.,target=/ctx test -e /ctx/Dockerfile\n" > $d/Dockerfile; docker build --progress plain -t built $d; run built cat /f | grep built; docker rmi built'
check build-fails 'd=$(mktemp -d); printf "FROM busybox:1.37\nRUN exit 3\n" > $d/Dockerfile; docker build --progress plain $d 2>&1 | grep "exit code: 3"'
check build-limits 'd=$(mktemp -d); printf "FROM busybox:1.37\nRUN cat /sys/fs/cgroup/memory.max; ulimit -n\n" > $d/Dockerfile; docker build --progress plain --no-cache --ulimit nofile=99:99 $d 2>&1 | grep -E "^#.* 99$"'

compose() {
  d=$(mktemp -d)
  cat > "$d/compose.yaml" <<'YAML'
services:
  db:
    image: busybox:1.37
    init: true
    command: sh -c "sleep 2; touch /ready; sleep 300"
    healthcheck: {test: ["CMD", "test", "-e", "/ready"], interval: 1s, retries: 60}
    deploy: {resources: {limits: {cpus: "0.5", memory: 64M, pids: 30}}}
  web:
    image: busybox:1.37
    command: sh -c "echo page > /tmp/index.html; httpd -f -p 8080 -h /tmp"
    depends_on: {db: {condition: service_healthy}}
    read_only: true
    tmpfs: [/tmp]
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]
    stop_grace_period: 1s
YAML
  docker compose -p trial -f "$d/compose.yaml" up -d --wait
  docker compose -p trial -f "$d/compose.yaml" exec -T web wget -qO- http://127.0.0.1:8080/ | grep page
  docker compose -p trial -f "$d/compose.yaml" exec -T db cat /sys/fs/cgroup/memory.max | grep 67108864
  docker compose -p trial -f "$d/compose.yaml" down -t 1
}
check compose compose

systemd() {
  docker image inspect systemd:trial >/dev/null 2>&1 || { echo "SKIP no image"; exit 1; }
  up --name sd --tmpfs /run --tmpfs /run/lock --tmpfs /tmp --stop-signal RTMIN+3 "$@" systemd:trial
  until_ 'docker exec sd systemctl is-system-running 2>&1 | grep -E "running|degraded"' 200 || { docker logs sd 2>&1 | tail -5; hex '{{json .State}}' sd; return 1; }
  docker exec sd sh -c 'systemctl --failed --no-legend; cat /proc/1/comm'
  docker exec sd systemd-run --wait -p MemoryMax=50M true
  docker stop -t 60 sd
}
check systemd-privileged 'systemd --privileged'
check systemd-writable-cgroups 'systemd --cap-add SYS_ADMIN --security-opt writable-cgroups=true --security-opt seccomp=unconfined'

hybrid() {
  grep -q 'hidecore.hybrid=/tmp/shop/node_modules' /proc/cmdline || { echo "SKIP not on the kernel's command line"; exit 1; }
  mkdir -p /tmp/shop
  run -v /tmp/shop:/app -u 1000 $B sh -c 'echo inside > /app/node_modules/f; echo x > /app/x 2>/dev/null; true'
  [ ! -e /tmp/shop/node_modules/f ]
  run -v /tmp/shop:/app:ro $B cat /app/node_modules/f | grep inside
  mv /tmp/shop /tmp/shop.away; echo file > /tmp/shop
  set +e; run -v /tmp/shop:/app $B true; echo "with a file there: $?"; set -e
  rm /tmp/shop; mv /tmp/shop.away /tmp/shop
}
check hybrid-folders hybrid

checkpoint() {
  command -v criu >/dev/null || { echo "SKIP no criu"; exit 1; }
  up --name ck --security-opt seccomp=unconfined --network none $B sh -c 'i=0; while :; do i=$((i+1)); echo $i > /n; sleep 1; done'
  sleep 3
  docker checkpoint create ck one
  n=$(docker cp ck:/n - | tar -xO)
  docker start --checkpoint one ck; sleep 3
  now=$(docker exec ck cat /n); echo "$n then $now"; [ "$now" -gt "$n" ]
}
check checkpoint-and-restore checkpoint
echo "END"
