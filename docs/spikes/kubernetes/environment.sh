#!/bin/sh
# Runs in the guest, as root of the VM. It stands in for what the agent would do:
# starts k3s as an environment that has a root, a hostname and a cgroup of its own,
# and enters the docker environment's processes and cgroups, because its pods are
# Docker's containers. Not part of hideCore.
# Usage: environment.sh start|stop [K3S_ARGUMENT…]
set -eu
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
docker=/sys/fs/cgroup/environments/docker
node=10.41.0.1

case ${ROLE:-$1} in
start)
  shift
  dockerd=$(for p in /proc/[0-9]*; do
    [ "$(cat "$p/comm" 2>/dev/null)" = dockerd ] && echo "${p#/proc/}" && break; done)
  # The node's address: the VM's own changes with its lease, this one never.
  ip link add hidecore-k8s type dummy 2>/dev/null || true
  ip addr replace "$node/32" dev hidecore-k8s
  ip link set hidecore-k8s up
  mkdir -p "$docker/kubernetes"
  echo $$ > "$docker/kubernetes/cgroup.procs"
  # The scripts and k3s come on a disk, which the docker environment mounts too.
  ROLE=docker exec /run/kit/k3s/bin/nsenter -t "$dockerd" -m -p -C -- /bin/sh -c '
    mkdir -p /mnt/kit /mnt/disk
    mountpoint -q /mnt/kit || mount -t erofs -o ro /dev/vdc /mnt/kit
    exec /bin/sh /mnt/kit/environment.sh "$@"' sh docker "$@"
  ;;
docker)
  # In the mounts of the docker environment. What kubelet mounts for a pod has to be
  # seen by dockerd: the one folder that is shared between the two.
  shift
  mountpoint -q /mnt/disk || mount -t ext4 /dev/vdb /mnt/disk
  keep=/mnt/disk/environments/kubernetes
  for dir in kubelet rancher; do
    mkdir -p "$keep/$dir" "/var/lib/$dir"
    mountpoint -q "/var/lib/$dir" || mount --bind "$keep/$dir" "/var/lib/$dir"
  done
  mount --make-shared /var/lib/kubelet
  ROLE=inside exec unshare -m -u --propagation shared /bin/sh /mnt/kit/environment.sh inside "$@"
  ;;
inside)
  shift
  # busybox has no `unchanged`: what was private is a group of its own now, and only
  # kubelet's folder still is in one with dockerd's.
  hostname hidecore
  new=/mnt/k8s
  mount --make-private /
  mkdir -p $new
  mount -t tmpfs tmpfs $new
  mount --make-private $new
  mkdir $new/base $new/upper $new/work $new/root
  mount -t erofs -o ro /dev/vda $new/base
  mount -t overlay overlay -o "lowerdir=$new/base,upperdir=$new/upper,workdir=$new/work" $new/root
  mount --make-private $new/root
  root=$new/root
  mkdir -p $root/opt/k3s $root/run $root/var/lib/kubelet $root/var/lib/rancher $root/var/lib/docker $root/.old
  mount --rbind /dev $root/dev
  mount --rbind /sys $root/sys
  mount -t proc proc $root/proc
  mount -t tmpfs tmpfs $root/run
  mkdir $root/run/network
  mount --bind /run/network $root/run/network
  touch $root/run/docker.sock
  mount --bind /run/docker.sock $root/run/docker.sock
  mount --bind /mnt/kit/k3s $root/opt/k3s
  for dir in kubelet rancher docker; do mount --rbind /var/lib/$dir $root/var/lib/$dir; done
  printf '127.0.0.1 localhost\n%s hidecore\n' "$node" > $root/etc/hosts
  cd $root
  pivot_root . .old
  mount --make-rprivate /.old
  umount -l /.old
  # k3s's own iptables stay out: Docker and k3s write with the same program.
  export PATH=/usr/sbin:/usr/bin:/sbin:/bin:/opt/k3s/bin
  unset ROLE
  exec /opt/k3s/bin/k3s server --docker --container-runtime-endpoint=unix:///run/docker.sock \
    --node-name=hidecore --node-ip=$node --flannel-iface=hidecore-k8s --flannel-backend=host-gw \
    --disable=traefik,servicelb,metrics-server --disable-cloud-controller --disable-helm-controller \
    --egress-selector-mode=disabled --write-kubeconfig=/var/lib/rancher/kubeconfig \
    --write-kubeconfig-name=hidecore "$@"
  ;;
stop)
  # k3s moves itself to a cgroup called `k3s`, beside the one it was started in.
  for name in kubernetes k3s; do
    [ ! -d "$docker/$name" ] || echo 1 > "$docker/$name/cgroup.kill"
  done
  # What runs of the cluster are containers of Docker's, with kubelet's label.
  export DOCKER_HOST=unix:///run/environments/docker/run/docker.sock
  /run/kit/docker ps -aq --filter label=io.kubernetes.pod.uid \
    | xargs -r /run/kit/docker rm -f >/dev/null
  # What it left in the VM's network and in the docker environment's mounts.
  for tables in iptables ip6tables; do
    $tables-save | grep -v -e KUBE- -e CNI- -e flannel | $tables-restore
  done
  /run/kit/k3s/bin/ipset destroy
  for link in cni0 hidecore-k8s; do ip link del $link 2>/dev/null || true; done
  dockerd=$(for p in /proc/[0-9]*; do
    [ "$(cat "$p/comm" 2>/dev/null)" = dockerd ] && echo "${p#/proc/}" && break; done)
  /run/kit/k3s/bin/nsenter -t "$dockerd" -m -- sh -c '
    grep -o " /var/lib/\(kubelet\|rancher\)[^ ]*" /proc/self/mountinfo | sort -ru | xargs -r umount -l'
  ;;
esac
