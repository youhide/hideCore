#!/bin/sh
# Tries what hideCore's Kubernetes is to do (ADR 0038), above all what k3s promises nobody:
# to be run at each new k3s (`VERSION` in crates/hidecore-core/src/kubernetes.rs). hideCore
# has to run with Kubernetes on. The check turns it off and on again, so not on a cluster
# that somebody works in. What it makes it removes.
# Needs docker, hidecore, kubectl and curl.
# Usage: [NAMES_PORT=80] [PAUSES=1] scripts/check-kubernetes.sh
# With PAUSES it also waits until the cluster pauses, for which nothing else may be in it: as
# long as `after` says in config.toml, and longer.
set -eu
registry=${REGISTRY:-public.ecr.aws/docker/library}
small=$registry/alpine:3
export DOCKER_CONTEXT=hidecore
unset DOCKER_HOST
for tool in docker hidecore kubectl curl; do
  command -v "$tool" >/dev/null || { echo "it needs $tool" >&2; exit 2; }
done

failed=0
passed() { echo "ok      $1"; }
broke() { echo "FAILED  $1"; failed=1; }
is() { if [ "$2" = "$3" ]; then passed "$1"; else broke "$1: $2, not $3"; fi; }

name=hidecore-check-$$
forward=$(mktemp)
k() { kubectl --context hidecore "$@"; }
in_ours() { k --namespace "$name" "$@"; }
clean() {
  k delete namespace "$name" --wait=false >/dev/null 2>&1 || true
  docker rm -f "$name" >/dev/null 2>&1 || true
  docker rmi -f "$name" >/dev/null 2>&1 || true
  kill "${forwards:-}" 2>/dev/null || true
  rm -f "$forward"
  rm -rf "${HOME:?}/$name"
}
trap clean EXIT
trap 'exit 1' INT TERM
k get --raw /readyz >/dev/null || { echo "turn it on first: hidecore kubernetes on" >&2; exit 2; }
docker image inspect "$small" >/dev/null 2>&1 || docker pull -q "$small" >/dev/null

# What runs in the engine, by its name.
inside() {
  docker run --rm --privileged --pid host --network host --cgroupns host "$small" sh -c "$1"
}

# 1. Docker is not in the cluster's cgroup: freezing or ending that would do so to the engine.
of_docker='cat /proc/$(pidof dockerd)/cgroup /proc/$(pidof containerd | cut -d" " -f1)/cgroup'
if inside "$of_docker" | grep -q kubernetes; then
  broke "k3s took Docker into its cgroup"
else
  passed "Docker is in its own cgroup"
fi

# 2. kubelet goes by what it was told: it deletes no images, however full the disk is.
settings=$(k get --raw /api/v1/nodes/hidecore/proxy/configz)
case $settings in
  *'"imageGCHighThresholdPercent":100'*) passed "kubelet deletes no images" ;;
  *) broke "kubelet would delete images" ;;
esac
case $settings in
  *'"evictionHard":{"memory.available":"50Mi"}'*) passed "a full disk is no reason to end pods" ;;
  *) broke "kubelet ends pods for something else than memory" ;;
esac

# 3. An image that was just built runs without a registry, and so does the next one.
k create namespace "$name" >/dev/null
answer() {
  printf 'FROM %s\nCMD ["sh", "-c", "echo %s; exec sleep 1000"]\n' "$small" "$1" |
    docker build -q -t "$name" - >/dev/null
  in_ours delete pod built --ignore-not-found --now >/dev/null 2>&1
  in_ours run built --image "$name" >/dev/null
  in_ours wait pod built --for condition=Ready --timeout 120s >/dev/null 2>&1 || true
  in_ours logs built 2>/dev/null || true
}
for try in $(seq 30); do
  k --namespace "$name" get serviceaccount default >/dev/null 2>&1 && break
  sleep 1
done
is "an image that was built here runs in a pod" "$(answer one)" one
is "built again, the new one runs" "$(answer two)" two

# 4. A service answers from another pod by its name, and a policy holds.
in_ours apply -f - >/dev/null <<IN
apiVersion: v1
kind: Pod
metadata: {name: server, labels: {app: server}}
spec:
  containers:
  - name: a
    image: $small
    command: [nc, -lk, -p, "80", -e, sh, -c, 'while read -r l && [ "\${#l}" -gt 1 ]; do :; done; printf "HTTP/1.0 200 OK\r\n\r\nhello\n"']
---
apiVersion: v1
kind: Service
metadata: {name: server}
spec: {selector: {app: server}, ports: [{port: 80}]}
IN
in_ours wait pod server --for condition=Ready --timeout 120s >/dev/null 2>&1 || true
ask() { in_ours exec built -- wget -q -T 3 -O - http://server 2>/dev/null || echo nothing; }
# The first name may be asked for before the names' own pod is there.
for try in $(seq 20); do
  answer=$(ask)
  [ "$answer" = nothing ] || break
  sleep 2
done
is "a service answers by its name" "$answer" hello
# On this computer it answers through kubectl, which takes `socat` in the engine.
in_ours port-forward service/server :80 >"$forward" 2>&1 & forwards=$!
for try in $(seq 20); do
  port=$(sed -n 's/^Forwarding from 127.0.0.1:\([0-9]*\) .*/\1/p' "$forward")
  [ -z "$port" ] || break
  sleep 0.5
done
is "and on this computer through kubectl port-forward" \
  "$(curl -s -m 10 "http://127.0.0.1:$port" || cat "$forward")" hello
kill "$forwards" 2>/dev/null || true
# And by its name, on the port of the names.
for names in ${NAMES_PORT:-80 7080}; do
  curl -s -m 5 "http://hidecore.localhost:$names" 2>/dev/null | grep -q "server.$name.k8s" && break
done
by_name() { curl -s -m 15 "http://$1.$name.k8s.hidecore.localhost:$names" || echo nothing; }
is "and on this computer by its name" "$(by_name server)" hello
in_ours create service clusterip empty --tcp 80 >/dev/null
sleep 2
case $(by_name empty) in
  *'no pod is ready'*) passed "one without a pod says so" ;;
  *) broke "one without a pod: $(by_name empty)" ;;
esac
# What no rule of the cluster's takes stays in the engine: here a port that it does not have.
cluster_ip=$(in_ours get service server -o jsonpath='{.spec.clusterIP}')
is "what is for a service does not leave the engine" \
  "$(inside "ip route get $cluster_ip" | grep -c 'dev hidecore-k8s')" 1
# A load balancer has its own port on this computer, says so, and so does a node port.
in_ours expose pod server --name balanced --type LoadBalancer --port 18480 --target-port 80 >/dev/null
in_ours expose pod server --name on-node --type NodePort --port 80 >/dev/null
node=$(in_ours get service on-node -o jsonpath='{.spec.ports[0].nodePort}')
for port in 18480 "$node"; do
  for try in $(seq 20); do
    answer=$(curl -s -m 5 "http://localhost:$port" || true)
    [ -z "$answer" ] || break
    sleep 0.5
  done
  is "a service answers on localhost:$port" "$answer" hello
done
address='{.status.loadBalancer.ingress[*].hostname}'
is "a load balancer has an address" \
  "$(in_ours get service balanced -o jsonpath="$address")" localhost
in_ours delete service balanced on-node >/dev/null
sleep 2
is "and the port goes with it" "$(curl -s -m 5 http://localhost:18480 || echo nothing)" nothing
in_ours apply -f - >/dev/null <<'IN'
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata: {name: nobody}
spec: {podSelector: {matchLabels: {app: server}}, policyTypes: [Ingress]}
IN
sleep 5
is "a policy keeps others out" "$(ask)" nothing
in_ours delete networkpolicy nobody >/dev/null

# 5. A folder of this computer's that a pod is given: one that is not there yet is made if it
# is in a shared one, and refused with the reason if it is not, not made in the engine.
case $(uname) in
  Darwin) in_engine=$HOME not_shared=/Users/Shared/$name ;;
  Linux) in_engine=$HOME not_shared=/home/$name ;;
  *) in_engine=/mnt$HOME not_shared=/mnt/$name ;; # Git's shell on Windows.
esac
# A Mac shares all of /Users, unless it is told otherwise.
refuses=1
if [ "$(uname)" = Darwin ] &&
  inside 'nsenter -t $(pidof dockerd) -m -- test -d /Users/Shared'; then
  refuses=
fi
with_folder() {
  in_ours apply -f - >/dev/null <<IN
apiVersion: v1
kind: Pod
metadata: {name: $1}
spec:
  containers:
  - {name: a, image: $small, command: [sh, -c, "echo hello > /x/file; exec sleep 1000"],
     volumeMounts: [{name: x, mountPath: /x}]}
  volumes: [{name: x, hostPath: {path: "$2"$3}}]
IN
}
with_folder plain "$in_engine/$name/plain" ''
with_folder create "$in_engine/$name/create" ', type: DirectoryOrCreate'
[ -z "$refuses" ] || with_folder refused "$not_shared" ', type: DirectoryOrCreate'
for pod in plain create; do
  in_ours wait pod "$pod" --for condition=Ready --timeout 60s >/dev/null 2>&1 || true
  for try in $(seq 10); do [ -s "$HOME/$name/$pod/file" ] && break; sleep 1; done
  is "a folder that is not there yet is made ($pod)" \
    "$(cat "$HOME/$name/$pod/file" 2>&1)" hello
done
if [ -n "$refuses" ]; then
  reason='{.status.containerStatuses[0].state.waiting.message}'
  for try in $(seq 30); do
    why=$(in_ours get pod refused -o jsonpath="$reason")
    case $why in *'Shared folders'*) break ;; esac
    sleep 1
  done
  case $why in
    *'Shared folders'*) passed "one that is not shared is refused, with the reason" ;;
    *) broke "one that is not shared: $why" ;;
  esac
  is "and it is not made in the engine" \
    "$(inside "nsenter -t \$(pidof dockerd) -m -- ls -d $not_shared" 2>/dev/null)" ""
else
  echo "skipped one that is not shared: all of /Users is"
fi
in_ours delete pod plain create refused --now --ignore-not-found >/dev/null

# 6. Off, nothing of it is left, and what else runs goes on.
docker run -d --name "$name" --restart no "$small" sleep 10000 >/dev/null
docker_before=$(inside 'pidof dockerd')
hidecore kubernetes off --yes >/dev/null
case $(by_name server) in
  hello | *starting*) broke "off, a service has its name still" ;;
  *) passed "off, no service has a name" ;;
esac
is "Docker goes on" "$(inside 'pidof dockerd')" "$docker_before"
is "and so do its containers" "$(docker inspect -f '{{.State.Running}}' "$name")" true
is "no pod is left" "$(docker ps -aq --filter label=io.kubernetes.pod.uid | wc -l | tr -d ' ')" 0
is "no process is left" "$(inside 'pidof k3s | wc -w' | tr -d ' ')" 0
left=$(inside 'nsenter -t 1 -m -- /usr/sbin/iptables-save; ip link' |
  grep -cE 'KUBE-|FLANNEL|cni0|hidecore-k8s' || true)
is "no rule and no link is left" "$left" 0

# 7. On again, it is as it was.
hidecore kubernetes on >/dev/null
in_ours wait pod server --for condition=Ready --timeout 180s >/dev/null 2>&1 || true
is "on again, the pods come back" "$(in_ours get pod server -o jsonpath='{.status.phase}')" Running
for try in $(seq 30); do
  answer=$(by_name server)
  [ "$answer" = hello ] && break
  sleep 1
done
is "and the service answers by its name" "$answer" hello

# 8. With nothing of the user's in it, it stands still until it is used. The container above
# keeps the engine from stopping.
is_paused() { hidecore kubernetes status | grep -q 'is paused'; }
until_paused() {
  for try in $(seq 300); do
    is_paused && return
    sleep 3
  done
  return 1
}
if [ -n "${PAUSES:-}" ]; then
  k delete namespace "$name" >/dev/null
  if until_paused; then passed "empty, it pauses"; else broke "it does not pause"; fi
  used() { inside 'awk "/usage_usec/ {print \$2}" /sys/fs/cgroup/k3s/cpu.stat'; }
  before=$(used)
  sleep 5
  is "and takes no processor time" "$(used)" "$before"
  k get namespaces >/dev/null 2>&1 || broke "paused, its API does not answer"
  if is_paused; then broke "it is used, and paused still"; else passed "used, it goes on"; fi
  until_paused || broke "it does not pause again"
  dns=$(docker ps -q --filter label=io.kubernetes.container.name=coredns)
  is "docker exec in one of its pods has it go on" \
    "$(docker exec "$dns" /coredns -version | grep -c CoreDNS)" 1
else
  echo "skipped whether it pauses: PAUSES=1 waits for that"
fi

exit "$failed"
