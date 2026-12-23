#!/bin/sh
# Docker's own commands against a remote engine, as the user `near`: through a context over
# ssh, and through a forwarded socket. LINK_LOG is slow-link.py's, to count connections.
#
#   cli.sh HOST LINK_LOG
host=$1
log=$2
export DOCKER_CONFIG=$(mktemp -d)
sock=$DOCKER_CONFIG/docker.sock
docker context create far --docker "host=ssh://$host" >/dev/null 2>&1
docker context create near --docker "host=unix://$sock" >/dev/null 2>&1
ssh -o BatchMode=yes -NT -L "$sock:/var/run/docker.sock" "$host" &
tunnel=$!
until [ -S "$sock" ]; do sleep 0.05; done
for command in "ps" "compose ls" "inspect web-1" "exec web-1 true" "logs --tail 10 talker"; do
    for context in far near; do
        before=$(grep -c open "$log")
        begun=$(date +%s%N)
        # shellcheck disable=SC2086
        docker --context $context $command >/dev/null 2>"$DOCKER_CONFIG/error" || cat "$DOCKER_CONFIG/error"
        ended=$(date +%s%N)
        after=$(grep -c open "$log")
        printf '%-28s %-5s %5d ms  %d new ssh connections\n' "docker $command" $context \
            $(((ended - begun) / 1000000)) $((after - before))
    done
done
kill $tunnel
