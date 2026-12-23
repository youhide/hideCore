#!/bin/sh
# hideCore's box for Linux (ADR 0028) as root in the distribution hidecore-trial, without
# hideCore's daemon: the agent, the base system and `pasta` of a published package.
#   box.sh hold [FOLDER…]   starts it with these folders shared, holds it until its input ends
#   box.sh docker ARGS…     Docker's command line at the Docker in the box
#   box.sh inside COMMAND…  a command in the box, as root there
set -eu
VERSION=0.2.0
room=/trial/box
cgroup=/sys/fs/cgroup/hidecore-trial

pid() {
  for one in $(cat $cgroup/box/agent/cgroup.procs 2>/dev/null); do
    # The agent is the box's first process.
    grep -q '^NSpid:.*[[:space:]]1$' /proc/$one/status 2>/dev/null && { echo "$one"; return; }
  done
  return 1
}

fetch() {
  [ -e $room/fetched ] && return
  case $(uname -m) in
    x86_64) arch=amd64; sum=47ae73b3ad88b37a75e68469b6e2b49f03a739ddd7ddfcbe01a0cc2a2bf2a043 ;;
    aarch64) arch=arm64; sum=72e296c8865319ab4428c7a807308d93df1abd41fc9e03c29dbb8e1ede4fad56 ;;
    *) echo "no package for $(uname -m)" >&2; exit 1 ;;
  esac
  mkdir -p $room/package
  cd $room/package
  file=hidecore_${VERSION}_$arch.deb
  if [ -e /trial/$file ]; then mv /trial/$file $file; else
    curl -fsSL -o $file "https://github.com/youhide/hideCore/releases/download/v$VERSION/$file"
  fi
  echo "$sum  $file" | sha256sum -c - >&2
  ar x $file
  tar xf data.tar.*
  rm $file data.tar.* control.tar.*
  mkdir -p $room/base
  tar xzf usr/lib/hidecore/guest/base.tar.gz -C $room/base
  touch $room/fetched
}

case $1 in
  hold)
    shift
    fetch
    guest=$room/package/usr/lib/hidecore/guest
    grep -q '^root:' /etc/subuid 2>/dev/null || echo root:100000:65536 >> /etc/subuid
    grep -q '^root:' /etc/subgid 2>/dev/null || echo root:100000:65536 >> /etc/subgid
    echo "cgroup controllers here: $(cat /sys/fs/cgroup/cgroup.controllers)"
    echo "handed on before this:   $(cat /sys/fs/cgroup/cgroup.subtree_control)"
    # The kernel is shared by all distributions: what is not handed on there stays so, and
    # is an answer of the trial.
    mkdir -p $cgroup
    for controller in $(cat $cgroup/cgroup.controllers); do
      echo +$controller > $cgroup/cgroup.subtree_control || echo "not handed on again: $controller"
    done
    [ -e $cgroup/box/cgroup.kill ] && echo 1 > $cgroup/box/cgroup.kill && sleep 1
    find $cgroup/box -depth -type d -exec rmdir {} + 2>/dev/null || true
    mkdir -p $cgroup/box $room/data
    rm -rf $room/run
    mkdir -p $room/run/door
    shares=
    for share; do shares="$shares hidecore.share=:$share"; done
    spec=$(python3 - "$room" "$cgroup/box" "$guest/pasta" "$shares" <<'P'
import json, sys
room, cgroup, pasta, boot = sys.argv[1:]
print(json.dumps({"base": f"{room}/base", "data": f"{room}/data", "run": f"{room}/run",
                  "cgroup": cgroup, "pasta": pasta, "memory": None, "cpus": None,
                  "ports": None, "boot": boot.strip()}))
P
)
    $guest/hidecore-guest box "$spec" &
    launcher=$!
    # Ends with its input, as with the program on Windows that holds it.
    cat > /dev/null || true
    echo 1 > $cgroup/box/cgroup.kill || true
    wait $launcher || true
    echo "the box ended"
    ;;
  docker)
    shift
    export DOCKER_HOST=unix:///proc/$(pid)/root/run/environments/docker/run/docker.sock
    export DOCKER_CONFIG=$room/config
    mkdir -p $DOCKER_CONFIG
    ln -sfn $room/package/usr/lib/hidecore/docker/cli-plugins $DOCKER_CONFIG/cli-plugins
    exec $room/package/usr/lib/hidecore/docker/bin/docker "$@"
    ;;
  inside)
    shift
    exec nsenter --target "$(pid)" --user --mount --pid --net --root --wd "$@"
    ;;
esac
