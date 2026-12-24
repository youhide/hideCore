#!/bin/sh
# In the box on Linux: k3s in Docker's environment, with a root, mounts and a hostname of
# its own. It stands in for what the agent would do, and is not part of hideCore.
# DOOR names another socket than Docker's own, such as door.py's.
set -eu
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
kit=/home/ana/kit; node=10.41.0.1; keep=/var/lib/hidecore/kubernetes
case ${ROLE:-docker} in
docker)
  ip link add hidecore-k8s type dummy 2>/dev/null || true
  ip addr replace "$node/32" dev hidecore-k8s; ip link set hidecore-k8s up
  for dir in kubelet rancher; do
    mkdir -p "$keep/$dir" "/var/lib/$dir"
    mountpoint -q "/var/lib/$dir" || mount --bind "$keep/$dir" "/var/lib/$dir"
  done
  mount --make-shared /var/lib/kubelet
  ROLE=inside exec unshare -m -u --propagation shared /bin/sh $kit/environment.sh "$@" ;;
inside)
  hostname hidecore
  # What was private is a group of its own now, and only kubelet's folder is in dockerd's.
  mount --make-private /
  new=/tmp/k8s; mkdir -p $new; mount -t tmpfs tmpfs $new; mount --make-private $new
  mkdir $new/upper $new/work $new/root
  base=$(ls -d /home/ana/.hidecore/guest/base-* | head -1)
  mount -t overlay overlay -o "lowerdir=$base,upperdir=$new/upper,workdir=$new/work,userxattr" $new/root
  mount --make-private $new/root; root=$new/root
  mkdir -p $root/opt/k3s $root/run $root/var/lib/kubelet $root/var/lib/rancher $root/var/lib/docker $root/.old $root/home
  mount --rbind /dev $root/dev; mount --rbind /sys $root/sys; mount -t proc proc $root/proc; mount -t tmpfs tmpfs $root/run
  mount --rbind /home $root/home
  touch $root/run/docker.sock; mount --bind ${DOOR:-/run/docker.sock} $root/run/docker.sock
  mount --bind $kit/k3s $root/opt/k3s
  for dir in kubelet rancher docker; do mount --rbind /var/lib/$dir $root/var/lib/$dir; done
  printf '127.0.0.1 localhost\n%s hidecore\n' "$node" > $root/etc/hosts
  # A link into /run in the base system.
  rm -f $root/etc/resolv.conf; cat /etc/resolv.conf > $root/etc/resolv.conf
  cd $root; pivot_root . .old; mount --make-rprivate /.old; umount -l /.old
  export PATH=/usr/sbin:/usr/bin:/sbin:/bin:/opt/k3s/bin; unset ROLE
  exec /opt/k3s/bin/k3s server --docker --container-runtime-endpoint=unix:///run/docker.sock \
    --node-name=hidecore --node-ip=$node --flannel-iface=hidecore-k8s --flannel-backend=host-gw \
    --disable=traefik,servicelb,metrics-server --disable-cloud-controller --disable-helm-controller \
    --egress-selector-mode=disabled --write-kubeconfig=/var/lib/rancher/kubeconfig \
    --write-kubeconfig-name=hidecore --kubelet-arg=feature-gates=KubeletInUserNamespace=true "$@" ;;
esac
