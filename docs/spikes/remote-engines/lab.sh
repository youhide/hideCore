#!/bin/sh
# Both ends of a remote engine on one Linux computer, for the measurements beside this
# file. As root, in a container or a VM that is thrown away: it makes two users.
#
#   lab.sh up FOLDER [ONE_WAY_MS] [MBIT]    lab.sh down FOLDER
#
# `far` has Docker, `near` is who looks. `near` reaches `far` as the host `slow`,
# through slow-link.py, and as `fast`, directly.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
what=$1
lab=$2
delay=${3:-50}
mbit=${4:-20}

stop() {
    for name in link sshd dockerd; do
        [ -f "$lab/$name.pid" ] || continue
        kill "$(cat "$lab/$name.pid")" 2>/dev/null || true
        rm -f "$lab/$name.pid"
    done
}

case $what in
down)
    stop
    ;;
up)
    mkdir -p "$lab" /run/sshd
    for user in near far; do
        id "$user" >/dev/null 2>&1 || useradd -m -s /bin/bash "$user"
    done
    getent group docker >/dev/null || groupadd docker
    usermod -aG docker -p '*' far # not locked: without PAM, sshd refuses such a user
    if [ ! -f "$lab/host" ]; then
        ssh-keygen -q -t ed25519 -N '' -f "$lab/host"
        su near -c 'mkdir -p -m 700 ~/.ssh; [ -f ~/.ssh/plain ] || ssh-keygen -q -t ed25519 -N "" -f ~/.ssh/plain
            [ -f ~/.ssh/locked ] || ssh-keygen -q -t ed25519 -N "open sesame" -f ~/.ssh/locked'
        su far -c 'mkdir -p -m 700 ~/.ssh'
        cat /home/near/.ssh/*.pub >/home/far/.ssh/authorized_keys
        chown far: /home/far/.ssh/authorized_keys
    fi
    cat >"$lab/sshd_config" <<END
Port 2222
ListenAddress 127.0.0.1
HostKey $lab/host
PidFile $lab/sshd.pid
AuthorizedKeysFile .ssh/authorized_keys
PasswordAuthentication no
UsePAM no
LogLevel VERBOSE
END
    cat >/home/near/.ssh/config <<END
Host slow
    Port 2223
Host fast
    Port 2222
Host slow fast
    HostName 127.0.0.1
    User far
    IdentityFile ~/.ssh/plain
    IdentitiesOnly yes
END
    printf '[127.0.0.1]:2222 %s\n[127.0.0.1]:2223 %s\n' "$(cut -d' ' -f1,2 "$lab/host.pub")" \
        "$(cut -d' ' -f1,2 "$lab/host.pub")" >/home/near/.ssh/known_hosts
    chown near: /home/near/.ssh/config /home/near/.ssh/known_hosts
    if [ ! -f "$lab/dockerd.pid" ]; then
        dockerd --data-root "$lab/docker-data" --exec-root "$lab/docker-exec" \
            --pidfile "$lab/dockerd.pid" -H unix:///var/run/docker.sock --group docker \
            --bridge=none --iptables=false --ip6tables=false >"$lab/dockerd.log" 2>&1 &
    fi
    [ -f "$lab/sshd.pid" ] || /usr/sbin/sshd -f "$lab/sshd_config" -E "$lab/sshd.log"
    if [ -f "$lab/link.pid" ]; then kill "$(cat "$lab/link.pid")" 2>/dev/null || true; fi
    : >"$lab/link"
    python3 "$here/slow-link.py" 2223 2222 "$delay" "$mbit" "$lab/link" >"$lab/link.out" 2>&1 &
    echo $! >"$lab/link.pid"
    until docker version >/dev/null 2>&1; do sleep 0.2; done
    if ! docker inspect talker >/dev/null 2>&1; then
        for number in 1 2 3 4 5 6 7 8 9 10; do
            docker run -d --name "web-$number" --network none --init \
                --label com.docker.compose.project=shop \
                --label "com.docker.compose.service=web-$number" busybox sleep 100000
        done
        docker run -d --name talker --network none --init busybox sh -c '
            i=0; while [ $i -lt 20000 ]; do i=$((i+1)); echo "line $i of a program that talks"; done
            while sleep 1; do date; done'
    fi >/dev/null
    ;;
esac
