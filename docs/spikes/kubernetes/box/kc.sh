#!/bin/sh
# kc.sh ARGUMENTS…: kubectl in the box
exec "$(dirname $0)/box.sh" init -c 'export KUBECONFIG=/var/lib/rancher/kubeconfig; exec /home/ana/kit/k3s/bin/k3s kubectl "$@"' kubectl "$@"
