#!/bin/bash
# start-time.sh RUN_SCRIPT KUBECONFIG LOG: seconds until API, node and coredns are ready
t0=$(date +%s.%N); el(){ echo "$(date +%s.%N) - $t0" | bc | cut -c1-5; }
nohup $1 > $3 2>&1 &
export KUBECONFIG=$2; K=$S/k3s/root/bin/kubectl
until [ -s $2 ] && $K get --raw /readyz >/dev/null 2>&1; do sleep .2; done; a=$(el)
until $K get node hidecore --no-headers 2>/dev/null | grep -q ' Ready'; do sleep .2; done; n=$(el)
until [ "$($K -n kube-system get deploy coredns -o jsonpath='{.status.readyReplicas}' 2>/dev/null)" = 1 ]; do sleep .2; done
echo "api $a node $n coredns $(el)"
