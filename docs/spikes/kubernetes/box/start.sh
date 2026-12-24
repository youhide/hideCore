# start.sh: the cluster on, and how long until its API answers
cd ~/kit; export PATH=/usr/lib/hidecore/bin:$PATH; for i in $(seq 40); do hidecore status 2>/dev/null | grep -q "docker: Docker, running" && break; docker info >/dev/null 2>&1; sleep 3; done
(setsid nohup ./box.sh kubernetes.scope /home/ana/kit/environment.sh > k3s.log 2>&1 </dev/null &); sleep 12
for i in $(seq 80); do pgrep -f "[k]3s server" >/dev/null || { echo "k3s ENDED"; grep fatal k3s.log | tail -2 | cut -c1-300; exit 1; }; [ "$(timeout 20 ./kc.sh get --raw /readyz 2>/dev/null)" = ok ] && break; sleep 3; done; echo "$(date +%T) api ready after $((12+i*3)) s or so"
