# freeze.sh: the cluster frozen for two minutes beside a running engine
exec 2>&1; export PATH=/usr/lib/hidecore/bin:$PATH XDG_RUNTIME_DIR=/run/user/1000; cd ~/kit; B=/sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/hidecore.service/box/environments/docker; D="$HOME/.hidecore/bin/docker --context hidecore"
./kc.sh delete pod thaw --now --ignore-not-found; u() { grep usage_usec $B/$1/cpu.stat | cut -d' ' -f2; }; sleep 20
a=$(u k3s) b=$(u kubepods); sleep 30; echo "awake, 30 s: k3s $((($(u k3s)-a)/300000))% pods $((($(u kubepods)-b)/300000))%"
for c in k3s kubernetes.scope kubepods; do [ -d $B/$c ] && echo 1 > $B/$c/cgroup.freeze; done; sleep 2
a=$(u k3s) b=$(u kubepods); sleep 120; echo "frozen, 120 s: k3s $(($(u k3s)-a)) us, pods $(($(u kubepods)-b)) us"
date +%T; timeout 60 $D run --rm busybox echo a container beside it; $D ps --format '{{.Names}} {{.Status}}' | cut -c1-70; date +%T
s=$(date +%s.%N); for c in kubepods kubernetes.scope k3s; do [ -d $B/$c ] && echo 0 > $B/$c/cgroup.freeze; done; ./kc.sh get nodes; echo "answered after $(echo "$(date +%s.%N)-$s" | bc 2>/dev/null || awk "BEGIN{print $(date +%s.%N)-$s}") s"
./kc.sh run thaw --image=alpine:3 --image-pull-policy=IfNotPresent --restart=Never --command -- sleep 900; ./kc.sh wait --for=condition=Ready pod/thaw --timeout=200s; ./kc.sh get pods -A
