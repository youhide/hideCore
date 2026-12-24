#!/bin/sh
# Tries that Kubernetes leaves nothing behind (ADR 0038): what is there before it is turned on
# for the first time is compared with what is there after it was used and turned off, and after
# the cluster was deleted. Files of the user's that a pod had, by the folder and by a part of
# it, have to stay as they are. hideCore has to run, and must have no cluster: this deletes the
# two that it makes.
# Needs docker and hidecore, and best no kubectl: then hideCore has to bring one and take it
# away again.
# Usage: scripts/check-kubernetes-gone.sh
set -eu
registry=${REGISTRY:-public.ecr.aws/docker/library}
small=$registry/alpine:3
export DOCKER_CONTEXT=hidecore
unset DOCKER_HOST KUBECONFIG
data=$HOME/.hidecore
settings=${XDG_CONFIG_HOME:-$HOME/.config}/hidecore/config.toml
PATH=$PATH:$data/bin
for tool in docker hidecore; do
  command -v "$tool" >/dev/null || { echo "it needs $tool" >&2; exit 2; }
done
case $(hidecore kubernetes status) in
  *' is off.'*) ;;
  *) echo "turn it off first: hidecore kubernetes off" >&2; exit 2 ;;
esac
if [ -e "$data/kubernetes.json" ]; then
  echo "there is a cluster, and this would delete it" >&2
  exit 2
fi

# On Linux it may have to ask for the administrator's one step.
yes=
[ "$(uname)" = Linux ] && yes=--yes
failed=0
folder=$(mktemp -d)
# Of the user's, where the computer shares it.
mine=$(mktemp -d "$HOME/hidecore-gone.XXXXXX")
mkdir "$mine/part"
echo one >"$mine/one"
echo two >"$mine/part/two"
name=hidecore-gone-$$
clean() {
  docker rm -fv "$name" >/dev/null 2>&1 || true
  docker volume rm "$name" >/dev/null 2>&1 || true
  rm -rf "$folder" "$mine"
}
trap clean EXIT
trap 'exit 1' INT TERM
docker image inspect "$small" >/dev/null 2>&1 || docker pull -q "$small" >/dev/null
# What is the user's, and has to stay.
docker run -d --name "$name" -v "$name:/data" "$small" sleep 100000 >/dev/null

# All that Kubernetes could leave something in, a line for each.
look() {
  {
    echo "== kubeconfig"
    # `kubectl` keeps a cache of its own beside it, also for other clusters.
    find "$HOME/.kube" -path "$HOME/.kube/cache/*" -prune -o -print 2>/dev/null | sort || true
    cksum "$HOME/.kube/config" 2>/dev/null || true
    echo "== hideCore's folder"
    find "$data" "$data/bin" -maxdepth 1 | sort -u
    for file in .profile .bash_profile .bashrc .zprofile .zshrc .config/fish/config.fish; do
      cksum "$HOME/$file" 2>/dev/null || true
    done
    cksum "$settings" 2>/dev/null || true
    echo "== Docker"
    docker ps -a --no-trunc --format '{{.ID}} {{.Names}} {{.State}}' | sort
    docker images -a --no-trunc --format '{{.ID}} {{.Repository}}:{{.Tag}}' | sort
    docker volume ls -q | sort
    docker network ls --no-trunc --format '{{.ID}} {{.Name}}' | sort
    # From inside of the engine, with its own programs.
    docker run --rm --privileged --pid host --network host --cgroupns host "$small" \
      nsenter -t 1 -m -- /bin/sh -c '
        for program in iptables ip6tables; do
          echo "== $program"
          # A table with nothing in it does nothing, and the kernel has no way to drop it.
          /usr/sbin/$program-save | sed "s/\[.*\]//" | awk "
            /^\*/ { table = \$0; next }
            /^(#|COMMIT|:[A-Z]+ ACCEPT)/ { next }
            { print table, \$0 }"
        done
        echo "== links"
        for link in /sys/class/net/*; do echo "${link##*/}"; done | grep -v ^veth
        echo "== mounts"
        cut -d" " -f2,3 /proc/1/mounts | grep -v "/var/lib/docker/\|/run/docker/" | sort
        echo "== settings"
        for setting in net/ipv4/conf/all/route_localnet net/ipv4/ip_forward \
          net/ipv6/conf/all/forwarding net/netfilter/nf_conntrack_max \
          net/netfilter/nf_conntrack_tcp_timeout_established \
          net/netfilter/nf_conntrack_tcp_timeout_close_wait vm/overcommit_memory \
          vm/panic_on_oom kernel/panic kernel/panic_on_oops kernel/keys/root_maxkeys \
          kernel/keys/root_maxbytes; do
          echo "$setting $(cat /proc/sys/$setting 2>/dev/null)"
        done
        echo "== what the engine keeps"
        find /var/lib/hidecore -maxdepth 1 | sort'
    echo "== cgroups"
    docker run --rm --privileged --pid host --network host --cgroupns host "$small" \
      sh -c 'cat /proc/$(pidof dockerd)/cgroup; find /sys/fs/cgroup -type d' |
      grep -vE '/[0-9a-f]{64}' | sort
  } >"$folder/$1" 2>&1
}

compare() {
  if diff -U0 "$folder/$2" "$folder/$3" >"$folder/diff"; then
    echo "ok      $1"
  else
    echo "FAILED  $1:"
    grep '^[-+]' "$folder/diff" | sed 1,2d
    failed=1
  fi
}

# What is in the user's folder, and whose it is.
files() { (cd "$mine" && find . -exec ls -ld {} + && find . -type f -exec cksum {} +) | sort; }

# A pod that has the user's folder, and a part of it once more.
borrow() {
  kubectl --context hidecore apply -f - >/dev/null <<IN
apiVersion: v1
kind: Pod
metadata: {name: borrower}
spec:
  volumes: [{name: mine, hostPath: {path: "$mine", type: Directory}}]
  containers:
  - name: a
    image: $small
    command: [sleep, inf]
    volumeMounts:
    - {name: mine, mountPath: /all}
    - {name: mine, mountPath: /part, subPath: part}
IN
  kubectl --context hidecore wait pod borrower --for condition=Ready --timeout 300s >/dev/null
  seen
}

# Without this the check would pass for a pod that had nothing.
seen() {
  seen=$(kubectl --context hidecore exec borrower -- cat /all/one /all/part/two /part/two | tr '\n' ' ')
  [ "$seen" = 'one two two ' ] && return
  echo "FAILED  the pod does not have the user's files: $seen"
  failed=1
}

untouched() {
  files >"$folder/files-now"
  compare "$1" files files-now
}

# A pod with a volume, one that ends, a service and a policy.
use() {
  kubectl --context hidecore apply -f - >/dev/null <<IN
apiVersion: v1
kind: PersistentVolumeClaim
metadata: {name: kept}
spec: {accessModes: [ReadWriteOnce], resources: {requests: {storage: 1Mi}}}
---
apiVersion: v1
kind: Pod
metadata: {name: server, labels: {app: server}}
spec:
  volumes: [{name: kept, persistentVolumeClaim: {claimName: kept}}]
  containers:
  - name: a
    image: $small
    command: [sh, -c, 'echo hello >> /w/kept; exec nc -lk -p 80 -e cat /w/kept']
    volumeMounts: [{name: kept, mountPath: /w}]
---
apiVersion: v1
kind: Pod
metadata: {name: ended}
spec:
  restartPolicy: Never
  containers: [{name: a, image: $small, command: ["true"]}]
---
apiVersion: v1
kind: Service
metadata: {name: server}
spec: {type: LoadBalancer, selector: {app: server}, ports: [{port: 80}]}
---
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata: {name: some}
spec: {podSelector: {matchLabels: {app: server}}, ingress: [{ports: [{port: 80}]}]}
IN
  kubectl --context hidecore wait pod server --for condition=Ready --timeout 300s >/dev/null
  sleep 5
}

files >"$folder/files"
look before
hidecore kubernetes on $yes >/dev/null
use
borrow
hidecore kubernetes off --yes >/dev/null
look off
untouched "off, the user's files are as they were"
# Off keeps the cluster, and nothing that is not in this list.
grep -vE '/(kubernetes\.json|kubernetes-(images|given|program)|kubernetes(\.log(\.old)?)?|bin/kubectl)$' \
  "$folder/off" | grep -vE 'rancher/' >"$folder/off-but-kept"
compare "off, only the cluster is left" before off-but-kept

hidecore kubernetes on $yes >/dev/null
# Its pods begin once it is on.
for try in $(seq 100); do
  hello=$(kubectl --context hidecore exec server -- cat /w/kept 2>/dev/null | head -1 || true)
  [ -n "$hello" ] && break
  sleep 3
done
if [ "$hello" = hello ]; then
  echo "ok      on again, it is the same cluster, with its volumes"
else
  echo "FAILED  on again, its volume says: $hello"
  failed=1
fi
if hidecore kubernetes off --delete </dev/null | grep -q -- '--yes answers' &&
  [ -e "$data/kubernetes.json" ]; then
  echo "ok      without an answer nothing is deleted"
else
  echo "FAILED  it was deleted without an answer"
  failed=1
fi
kubectl --context hidecore wait pod borrower --for condition=Ready --timeout 300s >/dev/null
seen
hidecore kubernetes off --delete --yes >/dev/null
look deleted
compare "deleted, all is as before" before deleted
untouched "deleted while a pod had them, the user's files are as they were"

hidecore kubernetes on $yes >/dev/null
borrow
hidecore kubernetes off --yes >/dev/null
hidecore kubernetes delete --yes >/dev/null
look deleted
compare "turned off and then deleted, all is as before" before deleted
untouched "and so are the user's files"
exit "$failed"
