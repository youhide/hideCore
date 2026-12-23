#!/bin/sh
# Runs in the guest: which of the iptables rules that kube-proxy, the CNI plugins and
# the network policy controller write does this kernel take? Prints one line for each.
export PATH=/usr/sbin:/usr/bin:/sbin:/bin:/run/kit/k3s/bin
try() {
  if out=$(iptables -A TRY "$@" 2>&1); then echo "ok      $*"; else echo "REFUSED $*"; fi
}
iptables -N TRY
ipset create try hash:ip 2>/dev/null && echo "ok      ipset hash:ip" || echo "REFUSED ipset hash:ip"
ipset create try2 hash:net 2>/dev/null && echo "ok      ipset hash:net" || echo "REFUSED ipset hash:net"
ipset create try3 hash:ip,port 2>/dev/null && echo "ok      ipset hash:ip,port" || echo "REFUSED ipset hash:ip,port"
try -m comment --comment why -j RETURN
try -j REJECT --reject-with icmp-port-unreachable
try -p tcp -m multiport --dports 80,443 -j RETURN
try -m statistic --mode random --probability 0.5 -j RETURN
try -m recent --name one --rcheck --seconds 10 --reap -j RETURN
try -m limit --limit 10/minute --limit-burst 10 -j RETURN
try -j NFLOG --nflog-group 100
try -m physdev --physdev-is-bridged -j RETURN
try -m set --match-set try src -j RETURN
try -j MARK --set-xmark 0x10000/0x10000
try -m mark ! --mark 0x1/0x1 -j RETURN
try -m addrtype --src-type LOCAL -j RETURN
try -m conntrack --ctstate INVALID -j DROP
iptables -F TRY; iptables -X TRY; ipset destroy
