#!/bin/sh
# Runs a dockerd of its own, as root, for measure.py: Docker's static programs
# in DIR/docker, the runtimes in DIR/rt, everything else in DIR/run. It sees a
# version 2 cgroup tree alone, as in hideCore's guest, whatever the computer has.
# Usage: engine.sh DIR   (stays in the foreground; its socket is DIR/run/docker.sock)
set -eu
if [ "${2:-}" != inside ]; then
  mkdir -p "$1/run"
  cc -O2 -static -o "$1/rt/front" "$(dirname "$0")/front.c"
  for runtime in "$1"/rt/*; do
    name=$(basename "$runtime")
    case $name in front*) ;; *) ln -sf front "$1/rt/front-$name" ;; esac
  done
  exec unshare -m --propagation private sh "$0" "$1" inside
fi
dir=$1
umount -R /sys/fs/cgroup
mount -t cgroup2 none /sys/fs/cgroup
mkdir -p /sys/fs/cgroup/bench "$dir/run/memory"
# The peak of a group's memory is read from version 1, where the computer has it.
mount -t cgroup -o memory none "$dir/run/memory" || true
runtimes=
for front in "$dir"/rt/front-*; do
  runtimes="$runtimes --add-runtime=$(basename "$front" | sed 's/^front-/try-/')=$front"
done
export PATH="$dir/docker:$PATH"
# shellcheck disable=SC2086
exec dockerd --data-root "$dir/run/data" --exec-root "$dir/run/exec" \
  --pidfile "$dir/run/pid" --host "unix://$dir/run/docker.sock" \
  --iptables=false --ip6tables=false --log-level=warn \
  --cgroup-parent=/bench $runtimes
