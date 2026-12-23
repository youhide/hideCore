#!/bin/sh
# What the prototype sees when the link goes silent, ends, or both ends stay and Docker stops
# answering. As root, after `lab.sh up FOLDER`; PROTOTYPE is the built program.
#
#   life.sh FOLDER PROTOTYPE [SCENE]      all of them, or one
set -eu
here=$(cd "$(dirname "$0")" && pwd)
lab=$1
only=${3:-}
install -m 755 "$2" /home/near/prototype
key=$(cut -d' ' -f1,2 "$lab/host.pub")

for host in short:2231 long:2232 ended:2233 gone:2234; do
    port=${host#*:}
    grep -q "Port $port" /home/near/.ssh/config && continue
    printf 'Host %s\n    HostName 127.0.0.1\n    Port %s\n    User far\n    IdentityFile ~/.ssh/plain\n' \
        "${host%:*}" "$port" >>/home/near/.ssh/config
    echo "[127.0.0.1]:$port $key" >>/home/near/.ssh/known_hosts
done

# NAME PORT SECONDS, then what the link does: a word and for how long, in turns.
scene() {
    name=$1 port=$2 seconds=$3
    [ -z "$only" ] || [ "$only" = "$name" ] || return 0
    shift 3
    link=$lab/link-$name
    rm -f "$link.log"
    echo open >"$link"
    python3 "$here/slow-link.py" "$port" 2222 50 20 "$link" &
    proxy=$!
    sleep 0.5
    (
        while [ $# -gt 0 ]; do
            sleep "$1"
            echo "$2" >"$link"
            shift 2
        done
    ) &
    su near -c "~/prototype follow $name $seconds" >"$link.out" 2>&1
    kill $proxy
    wait $proxy 2>/dev/null || true
    {
        echo "== $name"
        cat "$link.out"
        echo "  connections to the server: $(grep -c open.[0-9] "$link.log")"
    }
}

scene short 2231 25 5 silent 8 open &
scene long 2232 58 5 silent 40 open &
scene ended 2233 50 5 closed 25 open &
scene gone 2234 58 2 closed &
wait
