# in the box: creates config maps one after the other, and says each that was accepted
export KUBECONFIG=/var/lib/rancher/kubeconfig; K=/home/ana/kit/k3s/bin/kubectl; $K proxy --port=8001 >/dev/null 2>&1 & sleep 4; i=0
while :; do i=$((i+1)); wget -q -O /dev/null --header 'Content-Type: application/json' --post-data "{\"apiVersion\":\"v1\",\"kind\":\"ConfigMap\",\"metadata\":{\"name\":\"$1-$i\"},\"data\":{\"n\":\"$(head -c 3000 /dev/urandom | base64 -w0)\"}}" http://127.0.0.1:8001/api/v1/namespaces/default/configmaps && echo "$1-$i"; done
