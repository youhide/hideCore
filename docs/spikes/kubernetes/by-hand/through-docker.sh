#!/bin/sh
export PATH=$S/k3s/root/bin:$S/k3s/root/bin/aux:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
export NO_PROXY=$NO_PROXY,192.0.2.0/24 no_proxy=$NO_PROXY,192.0.2.0/24
exec $S/k3s/root/bin/k3s server --docker --container-runtime-endpoint=unix:///run/hc-docker.sock   --data-dir $S/b/data --write-kubeconfig $S/b/kubeconfig --write-kubeconfig-name hidecore   --disable=traefik,servicelb,metrics-server --disable-cloud-controller --disable-helm-controller   --flannel-backend=host-gw --egress-selector-mode=disabled --node-name hidecore   --kubelet-arg=fail-cgroupv1=false "$@"
