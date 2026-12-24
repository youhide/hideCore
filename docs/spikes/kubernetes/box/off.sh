#!/bin/sh
# off.sh: the cluster turned off, from the computer. The engine and its containers stay.
cd /home/ana/kit; box=/sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/hidecore.service/box/environments/docker
D="$HOME/.hidecore/bin/docker --context hidecore"; t() { echo "$(date +%s.%N | cut -c1-14) $*"; }
t begin; for c in k3s kubernetes.scope; do [ -d $box/$c ] && echo 1 > $box/$c/cgroup.kill; done; t k3s killed
$D ps -aq --filter label=io.kubernetes.pod.uid | xargs -r $D rm -f -v >/dev/null; t pods gone
./box.sh init -c '
  for t in iptables ip6tables; do $t-save | grep -v -e KUBE- -e CNI- -e -i.flannel -e FLANNEL | $t-restore; done
  /home/ana/kit/k3s/bin/ipset destroy; for l in cni0 hidecore-k8s flannel.1; do ip link del $l 2>/dev/null; done
  while grep -q " /var/lib/\(kubelet\|rancher\)" /proc/1/mountinfo; do grep -o " /var/lib/\(kubelet\|rancher\)[^ ]*" /proc/1/mountinfo | sort -ru | xargs umount -l || break; done
  rmdir /var/lib/kubelet /var/lib/rancher; rm -rf /tmp/k8s; exit 0'
rmdir $box/k3s $box/kubernetes.scope 2>/dev/null; find $box/kubepods -depth -type d -exec rmdir {} \; 2>/dev/null; t clean
